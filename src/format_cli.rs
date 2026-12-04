//! CLI file selection and I/O for the shared formatter.

use std::fs;
use std::io::{self, Write};
use std::path::Path;

use parenox::formatter::{self, FormatOptions, Language};

use crate::cli::FmtOptions;
use crate::stdin_buffer;
use crate::workspace::matching_paths;

pub(super) fn run(options: FmtOptions) -> Result<u8, String> {
    let label = stdin_buffer::filename(
        &options.project.paths,
        options.stdin_filename.as_deref(),
        "fmt",
    )?;
    let stdin = label
        .map(|path| {
            let language = Language::for_path(path).ok_or_else(|| {
                format!(
                    "{}: --stdin-filename needs a .clj, .cljs, .cljc or .edn extension",
                    path.display(),
                )
            })?;
            Ok::<_, String>((path, language))
        })
        .transpose()?;
    if let Some((path, language)) = stdin {
        let [config, _] = options.project.manifests(Path::new(""));
        let format = if stdin_buffer::same_location(path, &config) {
            if options.project.config.is_some() {
                return Err(format!(
                    "{}: stdin filename conflicts with --config",
                    path.display()
                ));
            }
            FormatOptions::default()
        } else {
            options.project.load_for_format(Path::new(""))?.format
        };
        let source = stdin_buffer::read(path)?;
        let Some(formatted) = format_input(path, &source, language, &format) else {
            return Ok(1);
        };
        if options.check {
            return Ok(u8::from(would_change(path, &source, &formatted)));
        }
        write_stdout(&formatted)?;
        return Ok(0);
    }
    let settings = options.project.load_for_format(Path::new(""))?;
    let files = matching_paths(&settings.paths, |path| Language::for_path(path).is_some())?;
    if files.is_empty() {
        return Err("No Clojure or EDN files found".into());
    }
    if !options.check && !options.write && files.len() != 1 {
        return Err("Use --check or --write to format multiple files".into());
    }
    let mut changed = false;
    let mut invalid = false;
    let mut writes = Vec::new();
    for path in files {
        let label = path.display();
        let source = fs::read_to_string(&path).map_err(|error| format!("{label}: {error}"))?;
        let Some(formatted) = format_input(
            &path,
            &source,
            Language::for_path(&path).unwrap(),
            &settings.format,
        ) else {
            invalid = true;
            continue;
        };
        if !options.check && !options.write {
            write_stdout(&formatted)?;
        } else if options.check {
            changed |= would_change(&path, &source, &formatted);
        } else if formatted != source {
            writes.push((path, formatted));
        }
    }
    // Don't rewrite valid files in a batch that contains invalid source.
    if invalid {
        return Ok(1);
    }
    for (path, text) in writes {
        fs::write(&path, text).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(u8::from(changed))
}

fn format_input(
    path: &Path,
    source: &str,
    language: Language,
    options: &FormatOptions,
) -> Option<String> {
    match formatter::format(source, language, options) {
        Ok(formatted) => Some(formatted),
        Err(error) => {
            eprintln!(
                "{}:{}:{}: {}",
                path.display(),
                error.span.start.line(),
                error.span.start.column(),
                error.message
            );
            None
        }
    }
}

fn would_change(path: &Path, source: &str, formatted: &str) -> bool {
    let changed = formatted != source;
    if changed {
        eprintln!("{}: would reformat", path.display());
    }
    changed
}

fn write_stdout(formatted: &str) -> Result<(), String> {
    io::stdout()
        .lock()
        .write_all(formatted.as_bytes())
        .map_err(|error| error.to_string())
}
