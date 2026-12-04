//! Source-preserving expansion of standard clojure.test/are assertions.
use std::collections::{BTreeMap, BTreeSet};

use super::Globals;
use crate::reader::{Form, Kind};

const MAX_EXPANDED_BYTES: usize = 256 * 1024;
const MAX_EXPANDED_DEPTH: usize = 32;

pub(super) fn standard_expansion(globals: &Globals) -> bool {
    !globals.has_core_root_writes()
        && ["clojure.template", "clojure.walk"]
            .into_iter()
            .all(|namespace| !globals.project_namespaces.contains(namespace))
        && [
            ("clojure.test", "are"),
            ("clojure.test", "is"),
            ("clojure.template", "do-template"),
            ("clojure.template", "apply-template"),
            ("clojure.walk", "postwalk-replace"),
            ("clojure.walk", "postwalk"),
            ("clojure.walk", "walk"),
        ]
        .into_iter()
        .all(|(namespace, var)| !globals.has_root_write(namespace, var))
}

pub(super) fn check_rows(args: &[Form], mut check: impl FnMut(&Form) -> bool) -> bool {
    let [parameters, template, values @ ..] = args else {
        return false;
    };
    let Kind::Vector(parameters) = &parameters.kind else {
        return false;
    };
    if parameters.is_empty() {
        return values.is_empty();
    }
    if values.is_empty() || !values.len().is_multiple_of(parameters.len()) {
        return false;
    }
    let mut names = Vec::with_capacity(parameters.len());
    let mut unique = BTreeSet::new();
    for parameter in parameters {
        let Kind::Symbol(name) = &parameter.kind else {
            return false;
        };
        // The reader represents shorthand quote separately from (quote ...).
        if name == "quote" || (name.contains('/') && name != "/") || !unique.insert(name.as_str()) {
            return false;
        }
        names.push(name.as_str());
    }

    let mut covered = true;
    let mut remaining = MAX_EXPANDED_BYTES;
    for values in values.chunks_exact(names.len()) {
        let row: BTreeMap<_, _> = names.iter().copied().zip(values).collect();
        let Some(expanded) = expand(template, Some(&row), &mut remaining, MAX_EXPANDED_DEPTH)
        else {
            return false;
        };
        covered &= check(&expanded);
    }
    covered
}

fn expand(
    form: &Form,
    row: Option<&BTreeMap<&str, &Form>>,
    remaining: &mut usize,
    depth: usize,
) -> Option<Form> {
    let depth = depth.checked_sub(1)?;
    if let Kind::Symbol(name) = &form.kind
        && let Some(value) = row.and_then(|row| row.get(name.as_str()))
    {
        // Replacements are inserted as written and only evaluated at their
        // occurrence in the template. Their spans are the row's source spans.
        return expand(value, None, remaining, depth);
    }
    // The source width of a collection includes its children. Charge only
    // the delimiters here and count its expanded children separately.
    let bytes = match &form.kind {
        Kind::List(_) | Kind::Vector(_) | Kind::Map(_) | Kind::Set(_) | Kind::Quote(_) => 2,
        _ => form.span.end.offset - form.span.start.offset,
    };
    *remaining = remaining.checked_sub(bytes.max(1))?;
    let mut expand_items = |items: &[Form]| {
        items
            .iter()
            .map(|item| expand(item, row, remaining, depth))
            .collect::<Option<Vec<_>>>()
    };
    let kind = match &form.kind {
        Kind::List(items) => Kind::List(expand_items(items)?),
        Kind::Vector(items) => Kind::Vector(expand_items(items)?),
        // postwalk can collapse equal keys or elements during substitution.
        // Copy row collections intact and leave collection templates unchecked.
        Kind::Map(items) if row.is_none() => Kind::Map(expand_items(items)?),
        Kind::Set(items) if row.is_none() => Kind::Set(expand_items(items)?),
        Kind::Quote(quoted) => Kind::Quote(Box::new(expand(quoted, row, remaining, depth)?)),
        Kind::Symbol(_)
        | Kind::Keyword(_)
        | Kind::String(_)
        | Kind::Utf16String(_)
        | Kind::Regex { .. }
        | Kind::Character(_)
        | Kind::Number
        | Kind::SymbolicNumber(_)
        | Kind::Bool(_)
        | Kind::Nil => form.kind.clone(),
        _ => return None,
    };
    Some(Form {
        kind,
        span: form.span,
    })
}
