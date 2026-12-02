//! Written uses of JVM imports. No class loading or macro expansion.

use std::collections::BTreeMap;

use parenox_frontend::reader::{Form, Kind};

use crate::namespace_declaration::{leading_namespace, list_or_vector, static_clause};
use crate::written_forms::visit_all;
use crate::{Code, Finding, Level};

pub(super) fn check(forms: &[Form], level: Level, findings: &mut Vec<Finding>) {
    let Some((_, clauses, body)) = leading_namespace(forms) else {
        return;
    };
    let mut imports = BTreeMap::new();
    for clause in clauses {
        if !static_clause(clause) {
            return;
        }
        let Some((key, specs)) = list_or_vector(clause).and_then(<[_]>::split_first) else {
            return;
        };
        if key.keyword() == Some(":import")
            && !specs.iter().all(|spec| collect_imports(spec, &mut imports))
        {
            // Ambiguous short names or an unrecognized import.
            return;
        }
    }

    if imports.is_empty() {
        return;
    }
    let mut inspect = |form: &Form| {
        if let Kind::Symbol(symbol) = &form.kind {
            // These Vars may be passed as values (e.g. to apply), not just called directly.
            if may_inspect_or_change_namespace(symbol) {
                return false;
            }
            // Includes static calls and fields, method values, array classes
            // (Class/1) and the Class. constructor notation.
            let name = symbol
                .split_once('/')
                .map_or(symbol.as_str(), |(name, _)| name);
            imports.remove(name.strip_suffix('.').unwrap_or(name));
        }
        if let Kind::Metadata(meta, _) = &form.kind
            && let Some(pairs) = meta.map()
        {
            for [key, value] in pairs.as_chunks::<2>().0 {
                if key.keyword() == Some(":tag")
                    && let Kind::String(name) = &value.without_metadata().kind
                {
                    imports.remove(name.as_str());
                }
            }
        }
        true
    };
    let Kind::List(declaration) = &forms[0].without_metadata().kind else {
        return;
    };
    // The optional docstring and attribute map precede the clauses.
    let header = &declaration[1..declaration.len() - clauses.len()];
    // Namespace clauses declare names, they don't reference classes by short name.
    if !visit_all(header, &mut inspect) || !visit_all(body, &mut inspect) {
        return;
    }

    let before = findings.len();
    for (name, form) in imports {
        findings.push(Finding {
            code: Code::UnusedImport,
            level,
            span: form.without_metadata().span,
            message: format!("Imported class {name} has no written use in the JVM branch"),
        });
    }
    if findings.len() != before {
        findings.sort_by_key(|finding| finding.span.start.offset);
    }
}

fn collect_imports<'a>(spec: &'a Form, imports: &mut BTreeMap<&'a str, &'a Form>) -> bool {
    if let Some(class) = spec.symbol() {
        return class.rsplit_once('.').is_some_and(|(package, name)| {
            !package.is_empty() && simple_class(name) && imports.insert(name, spec).is_none()
        });
    }
    let Some((package, classes)) = list_or_vector(spec).and_then(<[_]>::split_first) else {
        return false;
    };
    package.symbol().is_some()
        && classes.iter().all(|class| {
            class
                .symbol()
                .is_some_and(|name| simple_class(name) && imports.insert(name, class).is_none())
        })
}

fn simple_class(name: &str) -> bool {
    !name.is_empty() && !name.contains(['.', '/'])
}

fn may_inspect_or_change_namespace(symbol: &str) -> bool {
    let name = symbol.strip_prefix("clojure.core/").unwrap_or(symbol);
    matches!(
        name,
        "*ns*"
            | "ns"
            | "in-ns"
            | "import"
            | "ns-imports"
            | "ns-map"
            | "ns-unmap"
            | "ns-resolve"
            | "resolve"
            | "eval"
            | "load"
            | "load-file"
            | "load-string"
            | "read"
            | "read-string"
    )
}
