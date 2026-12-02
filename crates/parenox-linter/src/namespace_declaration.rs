use std::collections::BTreeSet;

use parenox_frontend::reader::{Form, Kind};

use crate::{Code, Finding, Level, strip_first};

pub(super) fn leading_namespace(forms: &[Form]) -> Option<(&str, &[Form], &[Form])> {
    let (declaration, body) = forms.split_first()?;
    let Kind::List(items) = &declaration.without_metadata().kind else {
        return None;
    };
    let [head, name, clauses @ ..] = &items[..] else {
        return None;
    };
    if !matches!(head.symbol(), Some("ns" | "clojure.core/ns")) {
        return None;
    }
    let name = name.symbol()?;
    let clauses = strip_first(clauses, Form::is_string);
    let clauses = strip_first(clauses, |form| form.map().is_some());
    Some((name, clauses, body))
}

pub(super) fn selected_namespace<'a>(
    branches: impl Iterator<Item = Option<&'a [Form]>>,
) -> Option<&'a str> {
    let mut names = branches.map(|forms| forms.and_then(single_namespace));
    let first = names.next().flatten()?;
    names.all(|name| name == Some(first)).then_some(first)
}

pub(super) fn single_namespace(forms: &[Form]) -> Option<&str> {
    let (name, clauses, body) = leading_namespace(forms)?;
    let declared = !name.contains('/') && clauses.iter().all(static_clause);
    (declared && !body.iter().any(namespace_switch)).then_some(name)
}

// Only select scoped levels for recognized declaration shapes. Failing this
// check is not a lint finding; ordinary rules still inspect the same forms.
pub(super) fn static_clause(form: &Form) -> bool {
    let Kind::List(items) = &form.without_metadata().kind else {
        return false;
    };
    let Some((head, args)) = items.split_first() else {
        return false;
    };
    match head.keyword() {
        Some(":require" | ":require-macros" | ":use" | ":use-macros") => {
            !args.is_empty() && args.iter().all(static_libspec)
        }
        Some(":refer-clojure") => options_match(args, refer_option),
        Some(":refer") => args
            .split_first()
            .is_some_and(|(lib, args)| simple_symbol(lib) && options_match(args, refer_option)),
        Some(":import") => args.iter().all(|spec| {
            simple_symbol(spec)
                || list_or_vector(spec)
                    .is_some_and(|items| items.len() >= 2 && items.iter().all(simple_symbol))
        }),
        Some(":gen-class") => args.is_empty(),
        // Unknown clauses and explicit loads are not evidence of a static namespace.
        _ => false,
    }
}

fn static_libspec(form: &Form) -> bool {
    if simple_symbol(form) {
        return true;
    }
    let Some((library, options)) = form.vector().and_then(<[_]>::split_first) else {
        return false;
    };
    (simple_symbol(library) || library.is_string())
        && options_match(options, |name, value| match name {
            ":as" | ":as-alias" | ":default" => simple_symbol(value),
            ":refer" => value.keyword() == Some(":all") || symbols(value),
            ":refer-macros" => symbols(value),
            ":include-macros" => matches!(&value.without_metadata().kind, Kind::Bool(_)),
            _ => refer_option(name, value),
        })
}

fn options_match(forms: &[Form], valid: impl Fn(&str, &Form) -> bool) -> bool {
    let (pairs, []) = forms.as_chunks::<2>() else {
        return false;
    };
    let mut keys = BTreeSet::new();
    pairs.iter().all(|[key, value]| {
        key.keyword()
            .is_some_and(|name| keys.insert(name) && valid(name, value))
    })
}

fn refer_option(name: &str, value: &Form) -> bool {
    match name {
        ":only" | ":exclude" => symbols(value),
        ":rename" => value
            .map()
            .is_some_and(|pairs| pairs.iter().all(simple_symbol)),
        _ => false,
    }
}

fn symbols(form: &Form) -> bool {
    list_or_vector(form).is_some_and(|items| items.iter().all(simple_symbol))
}

pub(super) fn list_or_vector(form: &Form) -> Option<&[Form]> {
    match &form.without_metadata().kind {
        Kind::List(items) | Kind::Vector(items) => Some(items),
        _ => None,
    }
}

fn simple_symbol(form: &Form) -> bool {
    form.symbol()
        .is_some_and(|name| name == "/" || !name.contains('/'))
}

fn namespace_switch(form: &Form) -> bool {
    let check_call = |items: &[Form]| match items.first().and_then(Form::symbol) {
        Some("quote") => false,
        Some("set!")
            if matches!(
                items.get(1).and_then(Form::symbol),
                Some("*ns*" | "clojure.core/*ns*")
            ) =>
        {
            true
        }
        Some(name)
            if matches!(
                name.strip_prefix("clojure.core/")
                    .or_else(|| name.strip_prefix("cljs.core/"))
                    .unwrap_or(name),
                "ns" | "in-ns" | "eval" | "load" | "load-file" | "load-string"
            ) =>
        {
            true
        }
        _ => items.iter().any(namespace_switch),
    };
    match &form.without_metadata().kind {
        Kind::List(items) => check_call(items),
        Kind::AnonymousFunction(f) => check_call(&f.body),
        Kind::Vector(items)
        | Kind::Map(items)
        | Kind::Set(items)
        | Kind::AutoNamespacedMap { entries: items, .. } => items.iter().any(namespace_switch),
        Kind::SyntaxQuote(form) | Kind::Unquote { form, .. } => namespace_switch(form),
        _ => false,
    }
}

pub(super) fn check_duplicate_refer(forms: &[Form], level: Level, findings: &mut Vec<Finding>) {
    let Some((_, clauses, _)) = leading_namespace(forms) else {
        return;
    };
    for clause in clauses {
        let Kind::List(items) = &clause.without_metadata().kind else {
            continue;
        };
        let [key, specs @ ..] = items.as_slice() else {
            continue;
        };
        if key.keyword() != Some(":require") {
            continue;
        }
        for spec in specs {
            let Some(referred) = refer_vector(spec) else {
                continue;
            };
            let mut names = BTreeSet::new();
            for form in referred {
                if let Some(name) = form.symbol()
                    && !names.insert(name)
                {
                    findings.push(Finding {
                        code: Code::DuplicateRefer,
                        level,
                        span: form.without_metadata().span,
                        message: format!("Duplicate refer: {name}"),
                    });
                }
            }
        }
    }
}

fn refer_vector(spec: &Form) -> Option<&[Form]> {
    let (library, options) = spec.vector()?.split_first()?;
    if library.symbol().is_none() && !library.is_string() {
        return None;
    }
    let (pairs, []) = options.as_chunks::<2>() else {
        return None;
    };
    let mut refer = None;
    for [key, value] in pairs {
        match key.keyword()? {
            ":refer" => {
                if refer.replace(value).is_some() {
                    return None;
                }
            }
            ":as" | ":as-alias" | ":rename" | ":refer-macros" | ":include-macros" | ":default"
            | ":exclude" => {}
            _ => return None,
        }
    }
    refer?.vector()
}
