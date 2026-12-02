//! Lint diagnostics for an open source snapshot.
use parenox::Diagnostic;
use parenox_linter::{Code, Finding, Level};
use serde_json::{Value, json};

use super::text::Lines;

pub(super) fn render(
    finding: &Finding,
    checked: &[Diagnostic],
    lines: &Lines<'_>,
) -> Option<Value> {
    let checker_code = match finding.code {
        Code::ReaderError => Some("PNX9000"),
        Code::ReaderUnsupported => Some("PNX9001"),
        _ => None,
    };
    if let Some(code) = checker_code
        && checked.iter().any(|diagnostic| {
            diagnostic.code == code
                && diagnostic.span == finding.span
                && diagnostic.message == finding.message
        })
    {
        return None;
    }

    Some(json!({
        "source": "parenox-lint",
        "code": finding.code.name(),
        "severity": match finding.level { Level::Error => 1, Level::Warning => 2 },
        "range": lines.range(finding.span)?,
        "message": finding.message,
    }))
}
