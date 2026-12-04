mod check_baseline;
mod cli;
mod config;
mod deps_fetch;
mod extern_diff_cli;
mod format_cli;
mod lint_cli;
mod lsp;
mod nrepl;
mod runtime;
mod sarif;
mod stdin_buffer;
mod workspace;

use std::env;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use clap::{CommandFactory, Parser};
use parenox::{Diagnostic, ProjectReport, Report, Session, SharedSource, Source, output, reader};
use serde_json::json;

use check_baseline::Baseline;
use cli::{CheckOptions, Cli, Color, Command, DefinitionOptions, Format};
use config::ProjectConfig;
use workspace::{DiskProject, FileSnapshot};

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("parenox: {error}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<u8, String> {
    match Cli::parse().command {
        Some(Command::Check {
            options,
            stdin_filename,
            allow_incomplete,
            check_unannotated,
            baseline,
            emit_baseline,
        }) => check(
            options,
            if allow_incomplete {
                CheckMode::AllowIncomplete
            } else {
                CheckMode::Strict
            },
            check_unannotated,
            stdin_filename.as_deref(),
            Baseline::load(baseline.as_deref(), emit_baseline)?,
        ),
        Some(Command::Eval(options)) => runtime::eval(options),
        Some(Command::Run(options)) => runtime::run(options),
        Some(Command::Deps { command }) => deps_fetch::run(command),
        Some(Command::Test(options)) => runtime::run_tests(options),
        Some(Command::Nrepl(options)) => nrepl::run(options),
        Some(Command::Definition(options)) => definition(options),
        Some(Command::ValidateExterns(options)) => {
            check(options, CheckMode::ValidateExterns, false, None, None)
        }
        Some(Command::ExportExterns(options)) => export_externs(options),
        Some(Command::ProposeContracts {
            options,
            specs,
            externs_only,
        }) => propose_contracts(options, &specs, externs_only),
        Some(Command::Fmt(options)) => format_cli::run(options),
        Some(Command::Lint(options)) => lint_cli::run(options),
        Some(Command::DiffExterns(options)) => extern_diff_cli::run(options),
        Some(Command::Lsp(options)) => lsp::run(options),
        Some(Command::Syntax { path }) => syntax(&path),
        Some(Command::Bench { path, iterations }) => bench(&path, iterations as usize),
        None => {
            Cli::command().print_help().map_err(|err| err.to_string())?;
            println!();
            Ok(0)
        }
    }
}

fn syntax(path: &str) -> Result<u8, String> {
    let source = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    let parsed = reader::parse(&source);
    print!("{:#?}", parsed.syntax());
    let diagnostics: Vec<_> = parsed.errors.into_iter().map(Diagnostic::from).collect();
    eprint!(
        "{}",
        output::diagnostics(path, &source, &diagnostics, Color::Auto.enabled())
    );
    Ok(u8::from(!diagnostics.is_empty()))
}

fn definition(options: DefinitionOptions) -> Result<u8, String> {
    let config = options.project.load()?;
    let files = DiskProject::read_sources(&config)?;
    if files.is_empty() {
        return Err("No Clojure source files found".into());
    }
    let requested = Path::new(&options.file);
    let file = if files.contains_key(&options.file) {
        Some(options.file.as_str())
    } else {
        requested.canonicalize().ok().and_then(|requested| {
            files
                .keys()
                .find(|path| {
                    Path::new(path)
                        .canonicalize()
                        .is_ok_and(|found| found == requested)
                })
                .map(String::as_str)
        })
    };
    let target = file.and_then(|path| {
        let sources: Vec<_> = files
            .iter()
            .map(|(path, source)| Source { path, source })
            .collect();
        let mut session = Session::default();
        session.check_project(&sources, None);
        session.definition(path, options.offset)
    });
    println!(
        "{}",
        serde_json::to_string(&target).map_err(|err| err.to_string())?
    );
    Ok(u8::from(target.is_none()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckMode {
    Strict,
    AllowIncomplete,
    ValidateExterns,
}

impl CheckMode {
    fn apply(self, report: &mut Report) {
        if self == Self::AllowIncomplete {
            report.ok = report
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.severity == "warning");
        }
    }
}

fn check(
    options: CheckOptions,
    mode: CheckMode,
    check_unannotated: bool,
    stdin_filename: Option<&Path>,
    mut baseline: Option<Baseline>,
) -> Result<u8, String> {
    let validate_externs = mode == CheckMode::ValidateExterns;
    let stdin = check_stdin_input(&options.project.paths, stdin_filename, validate_externs)?;
    let label = stdin.map(Path::new);
    if let Some(label) = label
        && let Some(config) = &options.project.config
        && stdin_buffer::same_location(label, Path::new(config))
    {
        return Err(format!(
            "{}: stdin filename conflicts with --config",
            label.display()
        ));
    }
    let mut config = options.project.load_for_check()?;
    options.apply_extern_overrides(&mut config);
    if validate_externs && config.externs.is_empty() {
        return Err("validate-externs requires at least one --externs file".into());
    }
    let suppressions = std::mem::take(&mut config.suppressions);
    let classpath = config.classpath.take().unwrap_or_default();
    if stdin.is_some() {
        config.paths.clear();
    }
    let mut project = DiskProject::read_with_source_label(config, label)?;
    if let Some(path) = stdin {
        if project.files.contains_key(path) {
            return Err(format!(
                "{path}: stdin filename conflicts with a dependency source"
            ));
        }
        project
            .files
            .insert(path.into(), stdin_buffer::read(Path::new(path))?);
    }
    project.require_source_files()?;
    let DiskProject {
        files,
        externs,
        dependency_externs: dependencies,
    } = project;
    let format = options.format();
    let color = format == Format::Pretty && options.color.enabled();
    let show_banner = format == Format::Pretty
        && baseline
            .as_ref()
            .is_none_or(|baseline| !baseline.is_emitting());
    let mut session = Session::default().with_unannotated_bodies(check_unannotated);
    session.set_java_classpath(classpath);
    session.set_project_suppressions(suppressions);
    if files.len() == 1 && externs.is_empty() && dependencies.is_empty() {
        let (path, source) = files.first_key_value().unwrap();
        if show_banner {
            eprint!("{}", output::checking(&format!("`{path}`"), color));
        }
        let mut report = session.check(path, source);
        if let Some(baseline) = &mut baseline {
            baseline.apply(&session, &mut report, source);
        }
        mode.apply(&mut report);
        if let Some(baseline) = &baseline
            && baseline.emit()?
        {
            eprint!("{}", output::plain(&report));
            return Ok(u8::from(!report.ok));
        }
        match format {
            Format::Json => println!("{}", check_json(&report, baseline.as_ref())?),
            Format::Pretty => eprint!("{}", output::pretty(&report, source, color)),
            Format::Plain => print!("{}", output::plain(&report)),
            Format::Sarif => {
                write_check_sarif(
                    &mut io::stdout().lock(),
                    std::slice::from_ref(&report),
                    report.complete,
                    stdin,
                    baseline.as_ref(),
                )?;
            }
        }
        print_baseline_count(baseline.as_ref(), format);
        return Ok(u8::from(!report.ok));
    }
    let file_count = files.len();
    let shared_files;
    let (shared, sources): (Vec<_>, Vec<_>) = if validate_externs {
        (
            Vec::new(),
            files
                .iter()
                .map(|(path, source)| Source { path, source })
                .collect(),
        )
    } else {
        shared_files = files
            .into_iter()
            .map(|(path, source)| (path, Arc::<str>::from(source)))
            .collect::<Vec<_>>();
        let shared: Vec<_> = shared_files
            .iter()
            .map(|(path, source)| SharedSource { path, source })
            .collect();
        let sources = shared.iter().map(SharedSource::as_source).collect();
        (shared, sources)
    };
    let target = format!(
        "{} ({} source file{})",
        if validate_externs {
            "extern validation"
        } else {
            "project"
        },
        file_count,
        if file_count == 1 { "" } else { "s" }
    );
    if show_banner {
        eprint!("{}", output::checking(&target, color));
    }
    let extern_sources: Vec<_> = externs
        .iter()
        .chain(&dependencies)
        .map(FileSnapshot::as_source)
        .collect();
    let mut result = if validate_externs {
        let (checked, trusted) = extern_sources.split_at(externs.len());
        session.validate_externs_with_dependencies(&sources, checked, trusted)
    } else {
        session.check_shared_project_with_externs(&shared, &extern_sources)
    };
    if let Some(baseline) = &mut baseline {
        for (report, source) in result.files.iter_mut().zip(&sources) {
            baseline.apply(&session, report, source.source);
        }
    }
    if mode == CheckMode::AllowIncomplete || baseline.is_some() {
        for report in &mut result.files {
            mode.apply(report);
        }
        result.ok = result.files.iter().all(|report| report.ok);
    }
    if let Some(baseline) = &baseline
        && baseline.emit()?
    {
        for report in &result.files {
            eprint!("{}", output::plain(report));
        }
        return Ok(u8::from(!result.ok));
    }
    if format == Format::Sarif {
        write_check_sarif(
            &mut io::stdout().lock(),
            &result.files,
            result.complete,
            stdin,
            baseline.as_ref(),
        )?;
    } else if format == Format::Json {
        println!("{}", check_json(&result, baseline.as_ref())?);
    } else {
        for (report, source) in result
            .files
            .iter()
            .zip(sources.iter().chain(&extern_sources))
        {
            match format {
                Format::Pretty => {
                    eprint!("{}", output::file_diagnostics(report, source.source, color))
                }
                Format::Plain => print!("{}", output::plain(report)),
                Format::Json | Format::Sarif => unreachable!(),
            }
        }
        if format == Format::Pretty {
            eprint!("{}", output::project_summary(&result, &target, color));
        } else {
            println!(
                "Project: {} source files, {} checked, {} reused, {:.3} ms{}",
                file_count,
                result.stats.checked_functions,
                result.stats.reused_functions,
                result.stats.elapsed_us as f64 / 1000.0,
                if result.complete {
                    ""
                } else {
                    " (analysis incomplete)"
                },
            );
        }
    }
    print_baseline_count(baseline.as_ref(), format);
    Ok(u8::from(
        !result.ok || (validate_externs && !result.complete),
    ))
}

fn check_json(
    report: &impl serde::Serialize,
    baseline: Option<&Baseline>,
) -> Result<String, String> {
    match baseline {
        Some(baseline) if baseline.count() > 0 => baseline.json(report),
        _ => serde_json::to_string(report),
    }
    .map_err(|error| error.to_string())
}

fn print_baseline_count(baseline: Option<&Baseline>, format: Format) {
    let count = baseline.map_or(0, Baseline::count);
    if count == 0 {
        return;
    }
    let summary = format!(
        "Baseline matched {count} existing type finding{}",
        if count == 1 { "" } else { "s" }
    );
    match format {
        Format::Pretty => eprintln!("{summary}"),
        Format::Plain => println!("{summary}"),
        Format::Json | Format::Sarif => {}
    }
}

fn check_stdin_input<'a>(
    paths: &[String],
    filename: Option<&'a Path>,
    validate_externs: bool,
) -> Result<Option<&'a str>, String> {
    if validate_externs && paths.iter().any(|path| path == "-") {
        return Err("Only check supports input from stdin".into());
    }
    let Some(path) = stdin_buffer::filename(paths, filename, "check")? else {
        return Ok(None);
    };
    if !crate::workspace::is_clojure_source(path) {
        return Err(format!(
            "{}: --stdin-filename needs a .clj or .cljc extension",
            path.display()
        ));
    }
    path.to_str()
        .ok_or_else(|| "--stdin-filename must be UTF-8".into())
        .map(Some)
}

fn write_check_sarif(
    output: &mut impl Write,
    files: &[Report],
    complete: bool,
    stdin: Option<&str>,
    baseline: Option<&Baseline>,
) -> Result<(), String> {
    let mut report = sarif::Report::new()?;
    for file in files {
        let path = Path::new(&file.path);
        let artifact = if stdin == Some(file.path.as_str()) {
            sarif::ArtifactPath::Label(path)
        } else {
            sarif::ArtifactPath::File(path)
        };
        for finding in &file.diagnostics {
            report.record(
                artifact,
                &finding.code,
                finding.severity,
                &finding.message,
                finding.span,
            )?;
        }
        if let Some(baseline) = baseline {
            for finding in baseline.matched(&file.path) {
                report.record_baselined(
                    artifact,
                    &finding.code,
                    finding.severity,
                    &finding.message,
                    finding.span,
                )?;
            }
        }
    }
    report.write(output, "Parenox Type Checker", Some(complete))
}

fn export_externs(options: CheckOptions) -> Result<u8, String> {
    let mut config = options.resolved_config()?;
    let classpath = config.classpath.take().unwrap_or_default();
    let project = DiskProject::read(config)?;
    project.require_source_files()?;
    let sources = project.sources();
    let externs = project.all_externs();
    let mut session = Session::default();
    session.set_java_classpath(classpath);
    let export = session.export_externs(&sources, &externs);
    if let Some(edn) = export.edn {
        print!("{edn}");
        return Ok(0);
    }

    print_export_diagnostics(&options, &export.report, &sources, &externs)?;
    if !matches!(options.format(), Format::Json | Format::Sarif) {
        eprintln!("No externs exported: the check did not pass completely.");
    }
    Ok(1)
}

fn propose_contracts(
    options: CheckOptions,
    specs: &[String],
    externs_only: bool,
) -> Result<u8, String> {
    let project = DiskProject::read(options.resolved_config()?)?;
    project.require_source_files()?;
    let sources = project.sources();
    let externs = project.all_externs();
    let result = Session::default().propose_contracts(&sources, &externs, specs)?;
    let edn = if externs_only {
        result.externs
    } else {
        result.edn
    };
    if let Some(edn) = edn {
        print!("{edn}");
        return Ok(0);
    }
    print_export_diagnostics(&options, &result.report, &sources, &externs)?;
    Ok(1)
}

fn print_export_diagnostics(
    options: &CheckOptions,
    report: &ProjectReport,
    sources: &[Source<'_>],
    externs: &[Source<'_>],
) -> Result<(), String> {
    let format = options.format();
    let color = format == Format::Pretty && options.color.enabled();
    match format {
        Format::Json => eprintln!(
            "{}",
            serde_json::to_string(&report).map_err(|err| err.to_string())?
        ),
        Format::Sarif => {
            write_check_sarif(
                &mut io::stderr().lock(),
                &report.files,
                report.complete,
                None,
                None,
            )?;
        }
        Format::Plain | Format::Pretty => {
            for (file, source) in report.files.iter().zip(sources.iter().chain(externs)) {
                match format {
                    Format::Pretty => {
                        eprint!("{}", output::file_diagnostics(file, source.source, color))
                    }
                    Format::Plain => eprint!("{}", output::plain(file)),
                    Format::Json | Format::Sarif => unreachable!(),
                }
            }
        }
    }
    Ok(())
}

impl Color {
    fn enabled(self) -> bool {
        match self {
            Color::Always => true,
            Color::Never => false,
            Color::Auto => {
                env::var_os("NO_COLOR").is_none()
                    && (env::var_os("CLICOLOR_FORCE")
                        .is_some_and(|value| !value.is_empty() && value != "0")
                        || (io::stderr().is_terminal()
                            && env::var_os("TERM").is_none_or(|term| term != "dumb")))
            }
        }
    }
}

impl CheckOptions {
    fn resolved_config(&self) -> Result<ProjectConfig, String> {
        let mut config = self.project.load()?;
        self.apply_extern_overrides(&mut config);
        Ok(config)
    }

    fn apply_extern_overrides(&self, config: &mut ProjectConfig) {
        if !self.externs.is_empty() {
            config.externs.clone_from(&self.externs);
        }
        if !self.dependency_externs.is_empty() {
            config
                .dependency_externs
                .clone_from(&self.dependency_externs);
        }
    }
}

fn bench(path: &str, iterations: usize) -> Result<u8, String> {
    let source = fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let mut session = Session::default();
    let started = Instant::now();
    let initial = session.check(path, &source);
    let first_us = started.elapsed().as_micros();
    if !initial.ok {
        eprint!(
            "{}",
            output::pretty(&initial, &source, Color::Auto.enabled())
        );
        return Ok(1);
    }
    let mut times = Vec::with_capacity(iterations);
    let mut reused = 0;
    for _ in 0..iterations {
        let started = Instant::now();
        let report = session.check(path, &source);
        times.push(started.elapsed().as_micros());
        reused += report.stats.reused_functions;
    }
    times.sort_unstable();
    println!(
        "{}",
        json!({
            "path": path,
            "iterations": iterations,
            "first_check_us": first_us,
            "warm_p50_us": times[(iterations - 1) / 2],
            "warm_p95_us": times[(iterations * 95).div_ceil(100) - 1],
            "warm_max_us": times[iterations - 1],
            "reused_functions_total": reused,
            "scope": "in-process, unchanged single-file source; warm checks reuse parsing, declaration models and function diagnostics; excludes file I/O, process startup and JSON transport"
        })
    );
    Ok(0)
}
