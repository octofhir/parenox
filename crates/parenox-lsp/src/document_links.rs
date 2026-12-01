//! Links for simple, directly written `ns` requires.
use parenox_analysis::reader::{self, Conditionals, Form, Kind};
use serde_json::{Value, json};

use crate::text::Lines;

pub fn namespace_requires(
    source: &str,
    mut target: impl FnMut(&str, usize) -> Option<String>,
) -> Vec<Value> {
    // Keep reader branches opaque and never recover a declaration after an
    // ambiguous read. The checked resolver still confirms each source offset.
    let (forms, _) = reader::read_prefix(source, Conditionals::Preserve);
    let Some(clauses) = forms.iter().find_map(namespace_clauses) else {
        return Vec::new();
    };
    let lines = Lines::new(source);
    clauses
        .iter()
        .filter_map(require_specs)
        .flatten()
        .filter_map(simple_library_name)
        .filter_map(|name| {
            let range = lines.range(name.span)?;
            let target = target(name.symbol()?, name.span.start.offset)?;
            Some(json!({"range":range,"target":target}))
        })
        .collect()
}

fn namespace_clauses(form: &Form) -> Option<&[Form]> {
    let Kind::List(items) = &form.without_metadata().kind else {
        return None;
    };
    let [head, name, clauses @ ..] = items.as_slice() else {
        return None;
    };
    (matches!(head.symbol(), Some("ns" | "clojure.core/ns")) && name.symbol().is_some())
        .then_some(clauses)
}

fn require_specs(form: &Form) -> Option<&[Form]> {
    let Kind::List(items) = &form.kind else {
        return None;
    };
    let (head, specs) = items.split_first()?;
    (head.keyword() == Some(":require")).then_some(specs)
}

fn simple_library_name(form: &Form) -> Option<&Form> {
    let name = if let Some(vector) = form.vector() {
        let (name, options) = vector.split_first()?;
        // A second library name or nested libspec denotes a prefix vector.
        if options.first().is_some_and(|item| item.keyword().is_none()) {
            return None;
        }
        name.without_metadata()
    } else {
        form.without_metadata()
    };
    let symbol = name.symbol()?;
    (!symbol.contains('/')).then_some(name)
}
