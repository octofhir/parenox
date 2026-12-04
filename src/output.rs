//! Human-readable diagnostics. JSON is serialized directly from `Report` by the CLI.

use std::collections::BTreeMap;
use std::fmt::Write;

use annotate_snippets::{AnnotationKind, Group, Level, Patch, Renderer, Snippet};

use annotate_snippets::renderer::{AnsiColor, Effects, Style};

use crate::{ContractKind, ContractOrigin, Diagnostic, ProjectReport, Report, Stats};

pub fn contract_note(origin: &ContractOrigin) -> String {
    format!("Contract for {}: {}", origin.name, contract_source(origin))
}

pub fn callback_contract_note(origin: &ContractOrigin) -> String {
    format!(
        "Callback checked with {} ({})",
        origin.name,
        contract_source(origin)
    )
}

fn contract_source(origin: &ContractOrigin) -> String {
    let kind = match origin.kind {
        ContractKind::TSig => ":t/sig",
        ContractKind::SFdef => "s/fdef",
        ContractKind::Extern => "extern declaration",
        ContractKind::ExternLiteral => "extern literal value",
        ContractKind::Builtin => "built-in rule",
        ContractKind::MacroScope => "macro scope declaration",
        ContractKind::RecordFactory => "defrecord",
        ContractKind::Inferred => "inferred from the function body",
        ContractKind::SourceArity => "source parameter list",
    };
    match &origin.path {
        Some(path) => format!("{kind} in {path}"),
        None => kind.into(),
    }
}

fn renderer(color: bool) -> Renderer {
    if color {
        Renderer::styled()
    } else {
        Renderer::plain()
    }
}

struct Finding<'a> {
    diagnostic: &'a Diagnostic,
    contexts: Vec<&'a [String]>,
}

fn same_finding(left: &Diagnostic, right: &Diagnostic) -> bool {
    left.span == right.span
        && left.code == right.code
        && left.severity == right.severity
        && left.title() == right.title()
        && left.message == right.message
        && left.expected == right.expected
        && left.actual == right.actual
        && left.contract == right.contract
        && left.callback_contract == right.callback_contract
        && left.mismatch_path == right.mismatch_path
        && left.help == right.help
        && left.suggestions == right.suggestions
}

fn group_findings(diagnostics: &[Diagnostic]) -> Vec<Finding<'_>> {
    let mut findings: Vec<Finding<'_>> = Vec::new();
    let mut locations = BTreeMap::<_, Vec<usize>>::new();
    for diagnostic in diagnostics {
        let indices = locations
            .entry((
                diagnostic.span.start.offset,
                diagnostic.span.end.offset,
                diagnostic.code.as_str(),
            ))
            .or_default();
        let context = diagnostic.notes.as_slice();
        if let Some(&index) = indices
            .iter()
            .find(|&&index| same_finding(findings[index].diagnostic, diagnostic))
        {
            let contexts = &mut findings[index].contexts;
            if !context.is_empty() && !contexts.contains(&context) {
                contexts.push(context);
            }
        } else {
            indices.push(findings.len());
            findings.push(Finding {
                diagnostic,
                contexts: if context.is_empty() {
                    Vec::new()
                } else {
                    vec![context]
                },
            });
        }
    }
    findings
}

pub fn diagnostics(path: &str, source: &str, diagnostics: &[Diagnostic], color: bool) -> String {
    let renderer = renderer(color);
    let mut output = String::new();
    for finding in group_findings(diagnostics) {
        let diagnostic = finding.diagnostic;
        let title = diagnostic.title();
        let mut annotation =
            AnnotationKind::Primary.span(diagnostic.span.start.offset..diagnostic.span.end.offset);
        if let (Some(expected), Some(actual)) = (&diagnostic.expected, &diagnostic.actual) {
            annotation = annotation.label(format!("expected `{expected}`, found `{actual}`"));
        }
        let level = if diagnostic.severity == "warning" {
            Level::WARNING
        } else {
            Level::ERROR
        };
        let mut primary = level.primary_title(title).id(&diagnostic.code).element(
            Snippet::source(source)
                .path(path)
                .fold(true)
                .annotation(annotation),
        );
        if let Some(contract) = &diagnostic.contract {
            primary = primary.element(Level::NOTE.message(contract_note(contract)));
        }
        if let Some(contract) = &diagnostic.callback_contract {
            primary = primary.element(Level::NOTE.message(callback_contract_note(contract)));
        }
        let joined_contexts;
        if let [context] = finding.contexts.as_slice() {
            for note in *context {
                primary = primary.element(Level::NOTE.message(note));
            }
        } else {
            joined_contexts = finding
                .contexts
                .iter()
                .map(|context| context.join("\n"))
                .collect::<Vec<_>>();
            for context in &joined_contexts {
                primary = primary.element(Level::NOTE.message(context));
            }
        }
        if let Some(help) = &diagnostic.help {
            primary = primary.element(Level::HELP.message(help));
        }
        let mut groups = vec![primary];
        for suggestion in &diagnostic.suggestions {
            groups.push(
                Group::with_title(Level::HELP.secondary_title(&suggestion.message)).element(
                    Snippet::source(source)
                        .path(path)
                        .fold(true)
                        .patch(Patch::new(
                            suggestion.span.start.offset..suggestion.span.end.offset,
                            &suggestion.replacement,
                        )),
                ),
            );
        }
        writeln!(output, "{}\n", renderer.render(&groups)).unwrap();
    }
    output
}

pub fn file_diagnostics(report: &Report, source: &str, color: bool) -> String {
    let mut output = diagnostics(&report.path, source, &report.diagnostics, color);
    let renderer = renderer(color);
    for finding in report
        .suppressed
        .iter()
        .filter(|finding| finding.config_path.is_none())
    {
        let message = suppression_note(&report.path, finding);
        let note = Group::with_title(Level::NOTE.secondary_title(message));
        writeln!(output, "{}", renderer.render(&[note])).unwrap();
    }
    output
}

fn suppression_note(path: &str, finding: &crate::SuppressedDiagnostic) -> String {
    let start = finding.diagnostic.span.start;
    format!(
        "suppressed {} at {path}:{}:{}: {}",
        finding.diagnostic.code,
        start.line(),
        start.column(),
        finding.reason
    )
}

fn status(label: &str, message: std::fmt::Arguments<'_>, color: bool) -> String {
    let style = if color {
        AnsiColor::BrightGreen.on_default().effects(Effects::BOLD)
    } else {
        Style::new()
    };
    format!("{style}{label:>12}{style:#} {message}\n")
}

pub fn checking(target: &str, color: bool) -> String {
    status("Checking", format_args!("{target}"), color)
}

fn summary<'a>(
    target: &str,
    files: impl IntoIterator<Item = &'a Report>,
    ok: bool,
    complete: bool,
    stats: &Stats,
    color: bool,
) -> String {
    let mut errors = 0;
    let mut warnings = 0;
    let mut suppressed = 0;
    for file in files {
        suppressed += file.suppressed.len();
        for finding in group_findings(&file.diagnostics) {
            if finding.diagnostic.severity == "warning" {
                warnings += 1;
            } else {
                errors += 1;
            }
        }
    }
    if ok {
        let mut result = if suppressed == 0 {
            "no type errors".into()
        } else {
            format!("no unsuppressed type errors; {suppressed} suppressed")
        };
        if warnings > 0 {
            write!(
                result,
                ", analysis incomplete ({warnings} coverage warning{})",
                if warnings == 1 { "" } else { "s" }
            )
            .unwrap();
        }
        return status(
            "Finished",
            format_args!(
                "checking {target} — {result} ({} checked, {} reused, {:.3} ms)",
                stats.checked_functions,
                stats.reused_functions,
                stats.elapsed_us as f64 / 1000.0
            ),
            color,
        );
    }

    let renderer = renderer(color);
    let mut output = String::new();
    if !complete {
        let message = if suppressed == 0 {
            "check is incomplete; some constructs could not be analyzed".into()
        } else {
            format!("check is incomplete; {suppressed} findings suppressed")
        };
        let note = Group::with_title(Level::NOTE.secondary_title(message));
        writeln!(output, "{}", renderer.render(&[note])).unwrap();
    }
    let message = if errors == 0 {
        format!(
            "could not fully check {target} due to {warnings} coverage warning{}",
            if warnings == 1 { "" } else { "s" }
        )
    } else {
        format!(
            "could not check {target} due to {errors} previous error{}",
            if errors == 1 { "" } else { "s" }
        )
    };
    writeln!(
        output,
        "{}",
        renderer.render(&[Group::with_title(Level::ERROR.primary_title(&message))])
    )
    .unwrap();
    output
}

pub fn pretty(report: &Report, source: &str, color: bool) -> String {
    let mut output = file_diagnostics(report, source, color);
    output.push_str(&summary(
        &format!("`{}`", report.path),
        [report],
        report.ok,
        report.complete,
        &report.stats,
        color,
    ));
    output
}

pub fn project_summary(report: &ProjectReport, target: &str, color: bool) -> String {
    summary(
        target,
        &report.files,
        report.ok,
        report.complete,
        &report.stats,
        color,
    )
}

pub fn plain(report: &Report) -> String {
    let mut output = String::new();
    for diagnostic in &report.diagnostics {
        writeln!(
            output,
            "{}:{}:{}: {}{} {}",
            report.path,
            diagnostic.span.start.line(),
            diagnostic.span.start.column(),
            if diagnostic.severity == "warning" {
                "warning "
            } else {
                ""
            },
            diagnostic.code,
            diagnostic.message
        )
        .unwrap();
        if let Some(contract) = &diagnostic.contract {
            writeln!(output, "  note: {}", contract_note(contract)).unwrap();
        }
        if let Some(contract) = &diagnostic.callback_contract {
            writeln!(output, "  note: {}", callback_contract_note(contract)).unwrap();
        }
        for note in &diagnostic.notes {
            writeln!(output, "  note: {note}").unwrap();
        }
        if let Some(help) = &diagnostic.help {
            writeln!(output, "  help: {help}").unwrap();
        }
        for suggestion in &diagnostic.suggestions {
            writeln!(
                output,
                "  help: {}; replace {}:{}..{}:{} with {:?} (requires review)",
                suggestion.message,
                suggestion.span.start.line(),
                suggestion.span.start.column(),
                suggestion.span.end.line(),
                suggestion.span.end.column(),
                suggestion.replacement
            )
            .unwrap();
        }
    }
    let mut configured = 0;
    for finding in &report.suppressed {
        if finding.config_path.is_some() {
            configured += 1;
            continue;
        }
        writeln!(
            output,
            "  note: {}",
            suppression_note(&report.path, finding)
        )
        .unwrap();
    }
    if configured > 0 {
        writeln!(
            output,
            "  note: {configured} findings suppressed by project config"
        )
        .unwrap();
    }
    writeln!(
        output,
        "{}: {} ({} checked, {} reused, {} us, complete={})",
        report.path,
        if report.ok { "OK" } else { "FAILED" },
        report.stats.checked_functions,
        report.stats.reused_functions,
        report.stats.elapsed_us,
        report.complete
    )
    .unwrap();
    output
}
