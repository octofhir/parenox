//! Textual uses of explicit namespace aliases; do not infer unused dependencies.
use std::borrow::Cow;
use std::collections::BTreeMap;

use parenox_frontend::reader::{self, Conditionals, Form, Kind, Span};

use crate::namespace_declaration::leading_namespace;
use crate::{Code, Finding, Language, Level};

pub(super) fn check(
    source: &str,
    language: Language,
    clj: Option<&[Form]>,
    cljs: Option<&[Form]>,
    select_level: impl FnOnce(Option<&[Form]>) -> Option<Level>,
    findings: &mut Vec<Finding>,
) {
    let cross_dialect = matches!(language, Language::Cljc) && source.contains("#?");
    let Some(mut aliases) = clj
        .or(cljs)
        .and_then(|forms| branch_aliases(forms, cross_dialect))
    else {
        return;
    };
    // A preserved read can see selectors the two understood dialects omit.
    // Without a dispatch marker there are no conditionals to resolve.
    let level = if cross_dialect {
        let Ok(preserved) = reader::read_with(source, Conditionals::Preserve) else {
            return;
        };
        if !visit_all(&preserved, &mut known_conditional) {
            return;
        }
        let other = match (clj, cljs) {
            (Some(_), Some(forms)) => Ok(Cow::Borrowed(forms)),
            (Some(_), None) => {
                reader::read_with(source, Conditionals::Select(":cljs")).map(Cow::Owned)
            }
            _ => reader::read_with(source, Conditionals::Select(":clj")).map(Cow::Owned),
        };
        let Ok(other) = other else {
            return;
        };
        let Some(level) = select_level(Some(&other)) else {
            return;
        };
        let Some(other) = branch_aliases(&other, true) else {
            return;
        };
        for (start, alias) in other {
            aliases
                .entry(start)
                .and_modify(|previous| previous.used |= alias.used)
                .or_insert(alias);
        }
        level
    } else {
        let Some(level) = select_level(None) else {
            return;
        };
        level
    };

    let before = findings.len();
    for alias in aliases.values().filter(|alias| !alias.used) {
        findings.push(Finding {
            code: Code::UnusedAlias,
            level,
            span: alias.span,
            message: format!(
                "Namespace alias {} is not used as a prefix in this file",
                alias.name
            ),
        });
    }
    if findings.len() != before {
        findings.sort_by_key(|finding| finding.span.start.offset);
    }
}

struct Alias {
    name: String,
    span: Span,
    used: bool,
}

fn branch_aliases(forms: &[Form], cross_dialect: bool) -> Option<BTreeMap<usize, Alias>> {
    let (_, clauses, body) = leading_namespace(forms)?;
    let mut aliases = BTreeMap::<&str, (Span, bool)>::new();
    for clause in clauses {
        let Kind::List(items) = &clause.without_metadata().kind else {
            return None;
        };
        let (key, specs) = items.split_first()?;
        match key.keyword()? {
            ":require" | ":require-macros" => {
                for spec in specs {
                    if let Some((name, form)) = declared_alias(spec)?
                        && aliases.insert(name, (form.span, false)).is_some()
                    {
                        return None;
                    }
                }
            }
            // These may change name resolution; they do not declare explicit
            // aliases using a libspec recognized by this rule.
            ":use" | ":use-macros" => return None,
            _ => {}
        }
    }
    if aliases.is_empty() {
        return Some(BTreeMap::new());
    }

    let mut unused = aliases.len();
    let scanned = visit_all(body, &mut |form| {
        if dynamic_namespace(form) {
            return false;
        }
        if let Some(prefix) = alias_prefix(form)
            && let Some((_, used)) = aliases.get_mut(prefix)
            && !*used
        {
            *used = true;
            unused -= 1;
        }
        cross_dialect || unused != 0
    });
    if !scanned {
        // If no warning is possible, a single-branch scan can stop early.
        // Portable sources still need the dynamic-namespace guard in both
        // branches, even if this branch used every alias.
        return (!cross_dialect && unused == 0).then(BTreeMap::new);
    }
    Some(
        aliases
            .into_iter()
            .filter(|(_, (_, used))| cross_dialect || !used)
            .map(|(name, (span, used))| {
                (
                    span.start.offset,
                    Alias {
                        name: name.into(),
                        span,
                        used,
                    },
                )
            })
            .collect(),
    )
}

fn declared_alias(spec: &Form) -> Option<Option<(&str, &Form)>> {
    if spec.symbol().is_some() || spec.is_string() {
        return Some(None);
    }
    let (library, options) = spec.vector()?.split_first()?;
    if library.symbol().is_none() && !library.is_string() {
        return None;
    }
    let (pairs, []) = options.as_chunks::<2>() else {
        return None;
    };
    let mut alias = None;
    for [key, value] in pairs {
        match key.keyword()? {
            ":as" | ":as-alias" => {
                let name = value.symbol().filter(|name| !name.contains('/'))?;
                if alias.replace((name, value.without_metadata())).is_some() {
                    return None;
                }
            }
            ":refer" | ":rename" | ":refer-macros" | ":include-macros" | ":default"
            | ":exclude" => {}
            _ => return None,
        }
    }
    Some(alias)
}

fn alias_prefix(form: &Form) -> Option<&str> {
    let (prefix, name) = match &form.kind {
        Kind::Symbol(symbol) => symbol.split_once('/')?,
        Kind::Keyword(keyword) => keyword.strip_prefix("::")?.split_once('/')?,
        Kind::AutoNamespacedMap { alias, .. } => return alias.as_deref(),
        _ => return None,
    };
    (!name.is_empty()).then_some(prefix)
}

fn dynamic_namespace(form: &Form) -> bool {
    let items = match &form.kind {
        Kind::List(items) => items,
        Kind::AnonymousFunction(f) => &f.body,
        _ => return false,
    };
    let Some(head) = items.first().and_then(Form::symbol) else {
        return false;
    };
    let name = head
        .strip_prefix("clojure.core/")
        .or_else(|| head.strip_prefix("cljs.core/"))
        .unwrap_or(head);
    matches!(
        name,
        "ns" | "in-ns"
            | "alias"
            | "ns-aliases"
            | "ns-unalias"
            | "ns-unmap"
            | "require"
            | "use"
            | "refer"
            | "refer-clojure"
            | "create-ns"
            | "remove-ns"
            | "load"
            | "load-file"
            | "load-string"
            | "read-string"
            | "read"
            | "eval"
            | "ns-resolve"
            | "resolve"
    )
}

fn known_conditional(form: &Form) -> bool {
    let Kind::Conditional { form, .. } = &form.kind else {
        return true;
    };
    let Kind::List(items) = &form.kind else {
        return false;
    };
    let (pairs, []) = items.as_chunks::<2>() else {
        return false;
    };
    pairs
        .iter()
        .all(|[selector, _]| matches!(selector.keyword(), Some(":clj" | ":cljs" | ":default")))
}

fn visit_all(forms: &[Form], visit: &mut impl FnMut(&Form) -> bool) -> bool {
    forms.iter().all(|form| {
        visit(form)
            && match &form.kind {
                Kind::List(items)
                | Kind::Vector(items)
                | Kind::Map(items)
                | Kind::Set(items)
                | Kind::AutoNamespacedMap { entries: items, .. } => visit_all(items, visit),
                Kind::AnonymousFunction(f) => visit_all(&f.body, visit),
                Kind::Quote(form)
                | Kind::SyntaxQuote(form)
                | Kind::Unquote { form, .. }
                | Kind::Conditional { form, .. } => {
                    visit_all(std::slice::from_ref(form.as_ref()), visit)
                }
                Kind::Metadata(meta, form) | Kind::Tagged(meta, form) => {
                    visit_all(std::slice::from_ref(meta.as_ref()), visit)
                        && visit_all(std::slice::from_ref(form.as_ref()), visit)
                }
                _ => true,
            }
    })
}
