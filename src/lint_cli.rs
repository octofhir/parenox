//! CLI source input and reporting for the source linter.

use std::borrow::Cow;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use parenox::reader::Span;
use parenox_linter::{self, Code, Config, Finding, JvmFunctionEvidence, Language, Level};
use serde::Serialize;

use crate::cli::{LintFailLevel, LintFormat, LintOptions, ProjectOptions};
use crate::sarif::{self, ArtifactPath};
use crate::stdin_buffer;
use crate::workspace::matching_paths;

#[derive(Serialize)]
struct JsonFinding {
    path: String,
    code: &'static str,
    level: &'static str,
    span: Span,
    message: String,
}

#[derive(Serialize)]
struct JsonReport {
    version: u8,
    findings: Vec<JsonFinding>,
}

enum Report {
    Plain,
    Json(Vec<JsonFinding>),
    Sarif(sarif::Report),
}

impl Report {
    fn new(format: LintFormat) -> Result<Self, String> {
        Ok(match format {
            LintFormat::Plain => Self::Plain,
            LintFormat::Json => Self::Json(Vec::new()),
            LintFormat::Sarif => {
                let mut report = sarif::Report::new()?;
                report.declare_rules(Code::ALL.iter().map(|code| code.name()));
                Self::Sarif(report)
            }
        })
    }

    fn record(
        &mut self,
        output: &mut impl Write,
        path: ArtifactPath<'_>,
        finding: Finding,
    ) -> Result<(), String> {
        let code = finding.code.name();
        let level = finding.level.name();
        match self {
            Self::Plain => writeln!(
                output,
                "{}:{}:{}: {level}[{code}]: {}",
                path.path().display(),
                finding.span.start.line(),
                finding.span.start.column(),
                finding.message,
            )
            .map_err(|error| error.to_string()),
            Self::Json(findings) => {
                findings.push(JsonFinding {
                    path: path.path().display().to_string(),
                    code,
                    level,
                    span: finding.span,
                    message: finding.message,
                });
                Ok(())
            }
            Self::Sarif(report) => report.record(path, code, level, &finding.message, finding.span),
        }
    }

    fn write(self, output: &mut impl Write) -> Result<(), String> {
        match self {
            Self::Plain => return Ok(()),
            Self::Json(findings) => serde_json::to_writer(
                &mut *output,
                &JsonReport {
                    version: 1,
                    findings,
                },
            ),
            Self::Sarif(report) => return report.write(output, "Parenox Linter", None),
        }
        .map_err(|error| error.to_string())?;
        writeln!(output).map_err(|error| error.to_string())
    }
}

pub(super) fn run(options: LintOptions) -> Result<u8, String> {
    let stdin = stdin_input(&options)?;
    if let Some((label, _)) = stdin
        && let Some(config) = &options.config
        && stdin_buffer::same_location(label, config)
    {
        return Err(format!(
            "{}: stdin filename conflicts with --config",
            label.display()
        ));
    }
    let config = match &options.config {
        Some(path) => read_config(path)?,
        None => Config::default(),
    };
    let evidence = if options.function_sources.is_empty() {
        None
    } else {
        let sources =
            read_function_sources(&options.function_sources, stdin.map(|(label, _)| label))?;
        let inputs = sources
            .iter()
            .map(|(text, lang)| (text.as_str(), *lang))
            .collect::<Vec<_>>();
        Some(JvmFunctionEvidence::from_sources(&inputs, &config))
    };
    let mut stdout = io::stdout().lock();
    let mut failed = false;
    let mut report = Report::new(options.format)?;
    let mut lint_source =
        |path: ArtifactPath<'_>, source: &str, language: Language| -> Result<(), String> {
            let findings = match &evidence {
                None => parenox_linter::lint_with_config(source, language, &config),
                Some(evidence) => {
                    parenox_linter::lint_with_function_evidence(source, language, &config, evidence)
                }
            };
            for finding in findings {
                failed |= match options.fail_level {
                    LintFailLevel::Warning => true,
                    LintFailLevel::Error => finding.level == Level::Error,
                };
                report.record(&mut stdout, path, finding)?;
            }
            Ok(())
        };
    if let Some((path, language)) = stdin {
        let source = stdin_buffer::read(path)?;
        lint_source(ArtifactPath::Label(path), &source, language)?;
    } else {
        let roots = source_roots(&options)?;
        let files = matching_paths(roots.iter(), |path| language(path).is_some())?;
        if files.is_empty() {
            return Err("No Clojure source files found".into());
        }
        for path in files {
            let source = fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let language = language(&path).expect("paths were filtered by language");
            lint_source(ArtifactPath::File(&path), &source, language)?;
        }
    }
    report.write(&mut stdout)?;
    Ok(u8::from(failed))
}

fn read_function_sources(
    paths: &[PathBuf],
    stdin_label: Option<&Path>,
) -> Result<Vec<(String, Language)>, String> {
    paths
        .iter()
        .map(|path| {
            if stdin_label.is_some_and(|label| stdin_buffer::same_location(label, path)) {
                return Err(format!(
                    "{}: stdin filename conflicts with --function-source",
                    path.display()
                ));
            }
            let Some(dialect @ (Language::Clojure | Language::Cljc)) = language(path) else {
                return Err(format!(
                    "{}: --function-source needs a .clj or .cljc file",
                    path.display()
                ));
            };
            let source =
                fs::read_to_string(path).map_err(|error| format!("{}: {error}", path.display()))?;
            Ok((source, dialect))
        })
        .collect()
}

fn source_roots(options: &LintOptions) -> Result<Cow<'_, [PathBuf]>, String> {
    if !options.paths.is_empty() {
        return Ok(Cow::Borrowed(&options.paths));
    }
    // Lint the project's own paths, not external library sources or externs.
    let paths = if let Some(manifest) = &options.deps {
        crate::config::deps_paths(manifest, &options.aliases)?
    } else {
        ProjectOptions {
            aliases: options.aliases.clone(),
            ..ProjectOptions::default()
        }
        .load()?
        .paths
    };
    Ok(Cow::Owned(paths.into_iter().map(PathBuf::from).collect()))
}

fn stdin_input(options: &LintOptions) -> Result<Option<(&Path, Language)>, String> {
    let Some(path) =
        stdin_buffer::filename(&options.paths, options.stdin_filename.as_deref(), "lint")?
    else {
        return Ok(None);
    };
    let language = language(path).ok_or_else(|| {
        format!(
            "{}: --stdin-filename needs a .clj, .cljs or .cljc extension",
            path.display()
        )
    })?;
    Ok(Some((path, language)))
}

pub(super) fn read_config(path: &Path) -> Result<Config, String> {
    let label = path.display();
    let source = fs::read_to_string(path).map_err(|error| format!("{label}: {error}"))?;
    Config::from_edn(&source).map_err(|error| {
        format!(
            "{label}:{}:{}: {}",
            error.span.start.line(),
            error.span.start.column(),
            error.message
        )
    })
}

pub(super) fn language(path: &Path) -> Option<Language> {
    match path.extension()?.to_str()? {
        "clj" => Some(Language::Clojure),
        "cljs" => Some(Language::ClojureScript),
        "cljc" => Some(Language::Cljc),
        _ => None,
    }
}
