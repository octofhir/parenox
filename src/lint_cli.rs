//! CLI source input and reporting for the source linter.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use parenox::reader::Span;
use parenox_linter::{self, Config, Language};
use serde::Serialize;

use crate::cli::{LintFormat, LintOptions};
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

pub(super) fn run(options: LintOptions) -> Result<u8, String> {
    let stdin = stdin_input(&options)?;
    let config = match &options.config {
        Some(path) => read_config(path)?,
        None => Config::default(),
    };
    let mut stdout = io::stdout().lock();
    let mut found = false;
    let mut json = JsonReport {
        version: 1,
        findings: Vec::new(),
    };
    let mut lint_source = |path: &Path, source: &str, language: Language| -> Result<(), String> {
        let label = path.display();
        for finding in parenox_linter::lint_with_config(source, language, &config) {
            found = true;
            let code = finding.code.name();
            let level = finding.level.name();
            match options.format {
                LintFormat::Plain => writeln!(
                    stdout,
                    "{label}:{}:{}: {level}[{code}]: {}",
                    finding.span.start.line, finding.span.start.column, finding.message,
                )
                .map_err(|error| error.to_string())?,
                LintFormat::Json => json.findings.push(JsonFinding {
                    path: label.to_string(),
                    code,
                    level,
                    span: finding.span,
                    message: finding.message,
                }),
            }
        }
        Ok(())
    };
    if let Some((path, language)) = stdin {
        let mut source = String::new();
        io::stdin()
            .lock()
            .read_to_string(&mut source)
            .map_err(|error| format!("{}: cannot read stdin: {error}", path.display()))?;
        lint_source(path, &source, language)?;
    } else {
        let files = matching_paths(&options.paths, |path| language(path).is_some())?;
        if files.is_empty() {
            return Err("No Clojure source files found".into());
        }
        for path in files {
            let source = fs::read_to_string(&path)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            let language = language(&path).expect("paths were filtered by language");
            lint_source(&path, &source, language)?;
        }
    }
    if matches!(options.format, LintFormat::Json) {
        serde_json::to_writer(&mut stdout, &json).map_err(|error| error.to_string())?;
        writeln!(stdout).map_err(|error| error.to_string())?;
    }
    Ok(u8::from(found))
}

fn stdin_input(options: &LintOptions) -> Result<Option<(&Path, Language)>, String> {
    let stdin = options.paths.iter().any(|path| path.as_os_str() == "-");
    match (stdin, options.stdin_filename.as_deref()) {
        (false, None) => Ok(None),
        (false, Some(_)) => Err("--stdin-filename is only valid with '-'".into()),
        (true, _) if options.paths.len() != 1 => Err("Use one '-' by itself to lint stdin".into()),
        (true, None) => Err("Use --stdin-filename FILE when linting '-'".into()),
        (true, Some(path)) => {
            let language = language(path).ok_or_else(|| {
                format!(
                    "{}: --stdin-filename needs a .clj, .cljs or .cljc extension",
                    path.display()
                )
            })?;
            Ok(Some((path, language)))
        }
    }
}

fn read_config(path: &Path) -> Result<Config, String> {
    let label = path.display();
    let source = fs::read_to_string(path).map_err(|error| format!("{label}: {error}"))?;
    Config::from_edn(&source).map_err(|error| {
        format!(
            "{label}:{}:{}: {}",
            error.span.start.line, error.span.start.column, error.message
        )
    })
}

fn language(path: &Path) -> Option<Language> {
    match path.extension()?.to_str()? {
        "clj" => Some(Language::Clojure),
        "cljs" => Some(Language::ClojureScript),
        "cljc" => Some(Language::Cljc),
        _ => None,
    }
}
