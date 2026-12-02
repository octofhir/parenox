use std::collections::BTreeSet;

use parenox_frontend::reader::{Form, Kind};

use crate::namespace_declaration::leading_namespace;
use crate::{Code, Finding, Level, strip_first};

pub(super) fn check(forms: &[Form], level: Level, findings: &mut Vec<Finding>) {
    let clauses = leading_namespace(forms).map_or(&[][..], |(_, clauses, _)| clauses);
    let mut local_macros = BTreeSet::new();
    for form in forms {
        let Some(doc) = declaration_docstring(form, clauses, &mut local_macros) else {
            continue;
        };
        let dirty = match &doc.kind {
            Kind::String(text) => whitespace_at_edge(text.chars()),
            Kind::Utf16String(units) => {
                // All whitespace fits in one UTF-16 code unit. An unpaired
                // surrogate isn't whitespace and doesn't hide either edge.
                whitespace_at_edge(
                    units
                        .iter()
                        .map(|&unit| char::from_u32(u32::from(unit)).unwrap_or('\u{fffd}')),
                )
            }
            _ => false,
        };
        if dirty {
            findings.push(Finding {
                code: Code::DocstringLeadingTrailingWhitespace,
                level,
                span: doc.span,
                message: "Docstring should not have leading or trailing whitespace".into(),
            });
        }
    }
}

fn declaration_docstring<'a>(
    form: &'a Form,
    clauses: &[Form],
    local_macros: &mut BTreeSet<&'a str>,
) -> Option<&'a Form> {
    let Kind::List(items) = &form.without_metadata().kind else {
        return None;
    };
    let [head, name, tail @ ..] = items.as_slice() else {
        return None;
    };
    let name = name.symbol().filter(|name| !name.contains('/'))?;
    let head = head.symbol()?;
    let core_name = head
        .strip_prefix("clojure.core/")
        .or_else(|| head.strip_prefix("cljs.core/"))
        .unwrap_or(head);
    let doc = tail.first().filter(|form| form.is_string());
    match core_name {
        "ns" => doc,
        "def" if head == "def" && tail.len() == 2 => doc,
        "defn" | "defn-" | "defmacro"
            if head != core_name
                || (!local_macros.contains(head) && !namespace_shadows_macro(head, clauses)) =>
        {
            let tail = strip_first(tail, Form::is_string);
            let first = strip_first(tail, |form| form.map().is_some()).first()?;
            let arity = first.vector().is_some()
                || matches!(&first.without_metadata().kind, Kind::List(arity)
                    if arity.first().is_some_and(|params| params.vector().is_some()));
            if arity && core_name == "defmacro" && matches!(name, "defn" | "defn-" | "defmacro") {
                local_macros.insert(name);
            }
            doc.filter(|_| arity)
        }
        _ => None,
    }
}

fn whitespace_at_edge(mut chars: impl DoubleEndedIterator<Item = char>) -> bool {
    chars.next().is_some_and(doc_whitespace) || chars.next_back().is_some_and(doc_whitespace)
}

fn doc_whitespace(ch: char) -> bool {
    // Match clojure.string/trim (Java Character/isWhitespace), which keeps
    // non-breaking spaces intact.
    (ch.is_whitespace() && !matches!(ch, '\u{85}' | '\u{a0}' | '\u{2007}' | '\u{202f}'))
        || matches!(ch, '\u{1c}'..='\u{1f}')
}

fn namespace_shadows_macro(name: &str, clauses: &[Form]) -> bool {
    let named = |form: &Form| form.symbol() == Some(name);
    clauses.iter().any(|clause| {
        let Kind::List(items) = &clause.without_metadata().kind else {
            return false;
        };
        let [head, options @ ..] = items.as_slice() else {
            return false;
        };
        match head.keyword() {
            Some(":refer-clojure") => options.as_chunks::<2>().0.iter().any(|[key, value]| {
                let symbols = match &value.without_metadata().kind {
                    Kind::List(items) | Kind::Vector(items) => Some(items.as_slice()),
                    _ => None,
                };
                match key.keyword() {
                    Some(":exclude") => symbols.is_some_and(|items| items.iter().any(named)),
                    Some(":only") => symbols.is_some_and(|items| !items.iter().any(named)),
                    Some(":rename") => value.map().is_some_and(|pairs| {
                        pairs
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .any(|[from, to]| named(from) != named(to))
                    }),
                    _ => false,
                }
            }),
            Some(":require" | ":require-macros") => options
                .iter()
                .filter_map(Form::vector)
                .any(|spec| refers_macro_as(spec, name)),
            _ => false,
        }
    })
}

fn refers_macro_as(spec: &[Form], name: &str) -> bool {
    let Some((library, options)) = spec.split_first() else {
        return false;
    };
    let (pairs, []) = options.as_chunks::<2>() else {
        return false;
    };
    let renames = pairs
        .iter()
        .find(|[key, _]| key.keyword() == Some(":rename"))
        .and_then(|[_, value]| value.map())
        .unwrap_or_default();
    let renamed_to = |from: &str| {
        renames
            .as_chunks::<2>()
            .0
            .iter()
            .find(|[source, _]| source.symbol() == Some(from))
            .and_then(|[_, target]| target.symbol())
    };
    let core_library = matches!(library.symbol(), Some("clojure.core" | "cljs.core"));
    pairs.iter().any(|[key, value]| {
        matches!(key.keyword(), Some(":refer" | ":refer-macros"))
            && value.vector().is_some_and(|referred| {
                referred.iter().filter_map(Form::symbol).any(|from| {
                    renamed_to(from).unwrap_or(from) == name && !(core_library && from == name)
                })
            })
    })
}
