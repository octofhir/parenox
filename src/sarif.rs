//! Shared SARIF 2.1.0 output for CLI diagnostics.

use std::collections::BTreeSet;
use std::env;
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use parenox::reader::Span;
use reqwest::Url;
use serde_json::{Value, json};

const SOURCE_ROOT: &str = "%SRCROOT%";

#[derive(Clone, Copy)]
pub(super) enum ArtifactPath<'a> {
    File(&'a Path),
    Label(&'a Path),
}

impl<'a> ArtifactPath<'a> {
    pub(super) fn path(self) -> &'a Path {
        match self {
            Self::File(path) | Self::Label(path) => path,
        }
    }

    fn absolute(self, cwd: &Path) -> PathBuf {
        let path = cwd.join(self.path());
        // A URI consumer removes dot segments lexically. On disk, a parent
        // segment after a symlink can lead to a different file.
        if matches!(self, Self::File(_))
            && path.components().any(|part| part == Component::ParentDir)
            && let Ok(resolved) = path.canonicalize()
        {
            return resolved;
        }
        path
    }
}

pub(super) struct Report {
    cwd: PathBuf,
    base: Url,
    rules: BTreeSet<String>,
    results: Vec<Value>,
}

impl Report {
    pub(super) fn new() -> Result<Self, String> {
        let cwd = env::current_dir()
            .map_err(|error| format!("Cannot determine the SARIF source root: {error}"))?;
        let base = Url::from_directory_path(&cwd)
            .map_err(|()| format!("Cannot represent {} as a file URI", cwd.display()))?;
        Ok(Self {
            cwd,
            base,
            rules: BTreeSet::new(),
            results: Vec::new(),
        })
    }

    pub(super) fn declare_rules<'a>(&mut self, rules: impl IntoIterator<Item = &'a str>) {
        self.rules.extend(rules.into_iter().map(str::to_owned));
    }

    pub(super) fn record(
        &mut self,
        path: ArtifactPath<'_>,
        rule: &str,
        level: &str,
        message: &str,
        span: Span,
    ) -> Result<(), String> {
        let file = Url::from_file_path(path.absolute(&self.cwd))
            .map_err(|()| format!("Cannot represent {} as a file URI", path.path().display()))?;
        // URL-escape paths (including spaces, percent signs, '#' and Unicode).
        // Relativize paths represented with the working-directory prefix.
        let artifact = match file.as_str().strip_prefix(self.base.as_str()) {
            Some(relative) => {
                // An unescaped colon in the first component would parse as a scheme.
                let relative = if relative
                    .split('/')
                    .next()
                    .is_some_and(|part| part.contains(':'))
                {
                    format!("./{relative}")
                } else {
                    relative.to_owned()
                };
                json!({"uri": relative, "uriBaseId": SOURCE_ROOT})
            }
            None => json!({"uri": file.as_str()}),
        };
        if !self.rules.contains(rule) {
            self.rules.insert(rule.to_owned());
        }
        self.results.push(json!({
            "ruleId": rule,
            "level": level,
            "message": {"text": message},
            "locations": [{"physicalLocation": {
                "artifactLocation": artifact,
                "region": {
                    "startLine": span.start.line(),
                    "startColumn": span.start.column(),
                    "endLine": span.end.line(),
                    "endColumn": span.end.column()
                }
            }}]
        }));
        Ok(())
    }

    pub(super) fn record_baselined(
        &mut self,
        path: ArtifactPath<'_>,
        rule: &str,
        level: &str,
        message: &str,
        span: Span,
    ) -> Result<(), String> {
        self.record(path, rule, level, message, span)?;
        self.results.last_mut().unwrap()["baselineState"] = json!("unchanged");
        Ok(())
    }

    pub(super) fn write(
        self,
        output: &mut impl Write,
        tool: &str,
        complete: Option<bool>,
    ) -> Result<(), String> {
        let rules: Vec<_> = self.rules.into_iter().map(|id| json!({"id": id})).collect();
        let mut run = json!({
            "tool": {
                "driver": {
                    "name": tool,
                    "semanticVersion": env!("CARGO_PKG_VERSION"),
                    "informationUri": "https://github.com/octofhir/parenox",
                    "rules": rules
                }
            },
            "columnKind": "unicodeCodePoints",
            "originalUriBaseIds": {SOURCE_ROOT: {"uri": self.base.as_str()}},
            "results": self.results
        });
        if let Some(complete) = complete {
            run["properties"] = json!({"parenoxComplete": complete});
        }
        let log = json!({
            "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
            "version": "2.1.0",
            "runs": [run]
        });
        serde_json::to_writer(&mut *output, &log).map_err(|error| error.to_string())?;
        writeln!(output).map_err(|error| error.to_string())
    }
}
