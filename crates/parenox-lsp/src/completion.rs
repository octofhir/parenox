//! Complete symbols at the cursor using the lossless reader and project index.
mod dependencies;
mod import;
mod ns_form;
mod require;

use std::ops::Range;

pub use dependencies::DependencyCompletions;
use parenox_analysis::syntax::{SyntaxKind, SyntaxNode};
use parenox_analysis::{ArgumentKeyword, LocalCompletion, Session};
use parenox_classpath::JavaMemberKind;
use serde_json::{Value, json};

use super::text::Lines;

struct Core {
    name: &'static str,
    detail: &'static str,
    template: Option<&'static str>,
}

const CORE: &[Core] = &[
    Core {
        name: "ns",
        detail: "(ns name & clauses)",
        template: Some("${1:name}$0"),
    },
    Core {
        name: "def",
        detail: "(def name init)",
        template: Some("${1:name} $0"),
    },
    Core {
        name: "defn",
        detail: "(defn name [params*] body)",
        template: Some("${1:name} [${2:args}] $0"),
    },
    Core {
        name: "defn-",
        detail: "(defn- name [params*] body) — private",
        template: Some("${1:name} [${2:args}] $0"),
    },
    Core {
        name: "defmacro",
        detail: "(defmacro name [params*] body)",
        template: Some("${1:name} [${2:args}] $0"),
    },
    Core {
        name: "fn",
        detail: "(fn [params*] body)",
        template: Some("[${1:args}] $0"),
    },
    Core {
        name: "let",
        detail: "(let [bindings*] body)",
        template: Some("[${1:name} ${2:value}] $0"),
    },
    Core {
        name: "loop",
        detail: "(loop [bindings*] body)",
        template: Some("[${1:name} ${2:value}] $0"),
    },
    Core {
        name: "if",
        detail: "(if test then else)",
        template: Some("${1:test} ${2:then} ${3:else}$0"),
    },
    Core {
        name: "when",
        detail: "(when test body)",
        template: Some("${1:test} $0"),
    },
    Core {
        name: "cond",
        detail: "(cond & test-expr-pairs)",
        template: None,
    },
    Core {
        name: "case",
        detail: "(case expr & clauses)",
        template: None,
    },
    Core {
        name: "try",
        detail: "(try body* catch* finally?)",
        template: None,
    },
    Core {
        name: "->",
        detail: "(-> x & forms) — thread as first argument",
        template: None,
    },
    Core {
        name: "->>",
        detail: "(->> x & forms) — thread as last argument",
        template: None,
    },
    Core {
        name: "map",
        detail: "(map f) or (map f coll & colls)",
        template: None,
    },
    Core {
        name: "mapv",
        detail: "(mapv f coll & colls)",
        template: None,
    },
    Core {
        name: "filter",
        detail: "(filter pred) or (filter pred coll)",
        template: None,
    },
    Core {
        name: "reduce",
        detail: "(reduce f coll) or (reduce f init coll)",
        template: None,
    },
    Core {
        name: "assoc",
        detail: "(assoc m key val & kvs)",
        template: None,
    },
    Core {
        name: "get",
        detail: "(get m key) or (get m key not-found)",
        template: None,
    },
];

struct Site {
    range: Range<usize>,
    kind: SyntaxKind,
    empty_call: Option<bool>, // Some(true) if the head is followed by a closing paren.
    written_arity: Option<usize>,
    require: Option<require::Target>,
    import: Option<import::Target>,
}

impl Site {
    fn at(node: &SyntaxNode, offset: usize) -> Option<Self> {
        use SyntaxKind::*;
        let token = node
            .token_at_offset(u32::try_from(offset).ok()?.into())
            .find(|token| {
                matches!(token.kind(), Symbol | Keyword)
                    && usize::from(token.text_range().start()) < offset
            })?;
        let kind = token.kind();
        let parent = token.parent()?;
        if parent.ancestors().any(|node| {
            node.kind() == Discard
                || (kind == Symbol && matches!(node.kind(), Quote | SyntaxQuote | VarQuote))
        }) {
            return None;
        }
        let (empty_call, written_arity) = if matches!(parent.kind(), List | Error) {
            let mut forms = parent
                .children_with_tokens()
                .filter(|node| !node.kind().is_trivia());
            if forms.next().is_some_and(|node| node.kind() == OpenParen)
                && forms.next().and_then(|node| node.into_token()).as_ref() == Some(&token)
            {
                match forms.next() {
                    None => (Some(false), None),
                    Some(next) if next.kind() == CloseParen => (Some(true), None),
                    Some(first)
                        if kind == Symbol
                            && token.text().contains('/')
                            && parent.kind() == List
                            && !threading_parent(&parent) =>
                    {
                        let operands = std::iter::once(first).chain(forms).map(|form| form.kind());
                        (None, written_call_arity(operands))
                    }
                    _ => (None, None),
                }
            } else {
                (None, None)
            }
        } else {
            (None, None)
        };
        let bytes = token.text_range();
        Some(Self {
            range: usize::from(bytes.start())..usize::from(bytes.end()),
            kind,
            empty_call,
            written_arity,
            require: require::target(&token),
            import: import::target(&token),
        })
    }
}

fn written_call_arity(operands: impl Iterator<Item = SyntaxKind>) -> Option<usize> {
    use SyntaxKind::*;
    let mut arity = 0;
    for operand in operands {
        match operand {
            Discard => {}
            CloseParen => return (arity > 0).then_some(arity),
            Conditional | UnquoteSplicing | Error | ErrorToken => return None,
            _ => arity += 1,
        }
    }
    None
}

fn threading_parent(list: &SyntaxNode) -> bool {
    use SyntaxKind::*;
    list.parent()
        .filter(|parent| parent.kind() == List)
        .and_then(|parent| {
            parent
                .children_with_tokens()
                .filter(|form| !form.kind().is_trivia() && form.kind() != Discard)
                .nth(1)?
                .into_token()
        })
        .is_some_and(|head| {
            let name = head.text();
            matches!(
                name.strip_prefix("clojure.core/").unwrap_or(name),
                "->" | "->>" | "some->" | "some->>" | "cond->" | "cond->>" | "doto" | ".."
            )
        })
}

fn gap_at(node: &SyntaxNode, offset: usize) -> bool {
    use SyntaxKind::*;
    let Ok(offset) = u32::try_from(offset) else {
        return false;
    };
    node.token_at_offset(offset.into()).any(|token| {
        matches!(
            token.kind(),
            Whitespace
                | Comma
                | OpenParen
                | CloseParen
                | OpenBracket
                | CloseBracket
                | OpenBrace
                | CloseBrace
                | OpenSet
                | OpenAnonymousFunction
        ) && token.parent().is_some_and(|node| {
            !node
                .ancestors()
                .any(|node| matches!(node.kind(), Discard | Quote | SyntaxQuote | VarQuote))
        })
    })
}

fn local_item(local: &LocalCompletion<'_>, range: &Value) -> Value {
    let name = local.name.as_ref();
    let mut item = json!({"label":name,"kind":6,"textEdit":{"range":range,"newText":name}});
    if let Some(detail) = &local.inferred_type {
        item["detail"] = json!(detail);
    }
    item
}

/// Cursor and lossless syntax for the same source snapshot.
pub struct CompletionPosition<'a> {
    pub lines: &'a Lines<'a>,
    pub syntax: &'a SyntaxNode,
    pub offset: usize,
}

pub fn complete(
    session: &Session,
    path: &str,
    uri: &str,
    position: CompletionPosition<'_>,
    snippets: bool,
    dependencies: &DependencyCompletions,
) -> Option<Value> {
    const LIMIT: usize = 60;
    let CompletionPosition {
        lines,
        syntax,
        offset,
    } = position;
    let source = lines.source();
    let Some(site) = Site::at(syntax, offset) else {
        if let Some(target) = require::gap(syntax, offset) {
            let cursor = lines.position(offset)?;
            let range = json!({"start":cursor,"end":cursor});
            let items =
                require::complete(session, path, target, "", &range, LIMIT + 1, dependencies);
            return Some(completion_list(items, LIMIT));
        }
        if !gap_at(syntax, offset) {
            return None;
        }
        let locals = session.complete_local_gap(path, offset, LIMIT + 1)?;
        let cursor = lines.position(offset)?;
        let range = json!({"start":cursor,"end":cursor});
        let items: Vec<_> = locals
            .iter()
            .take(LIMIT)
            .map(|local| local_item(local, &range))
            .collect();
        return Some(json!({"isIncomplete":locals.len() > LIMIT,"items":items}));
    };
    let prefix = &source[site.range.start..offset];
    let range =
        json!({"start": lines.position(site.range.start)?, "end": lines.position(site.range.end)?});
    let items: Vec<_> = if let Some(target) = site.import {
        import::complete(target, prefix, &range, LIMIT + 1, dependencies)
    } else if let Some(target) = site.require {
        require::complete(
            session,
            path,
            target,
            prefix,
            &range,
            LIMIT + 1,
            dependencies,
        )
    } else if site.kind == SyntaxKind::Keyword {
        if let Some(values) =
            session.complete_argument_keyword(path, site.range.clone(), offset, LIMIT + 1)
        {
            values
                .into_iter()
                .map(|suggestion| match suggestion {
                    ArgumentKeyword::Value(value) => {
                        json!({"label":value,"kind":20,"detail":"Allowed argument value",
                               "textEdit":{"range":range,"newText":value}})
                    }
                    ArgumentKeyword::Field {
                        keyword,
                        required,
                        value_type,
                    } => {
                        let role = if required {
                            "Required key"
                        } else {
                            "Optional key"
                        };
                        let detail = value_type
                            .map_or_else(|| role.to_owned(), |ty| format!("{role} · {ty}"));
                        // Preserve required-first ordering when the client sorts the list.
                        let sort_text = format!("{}{keyword}", u8::from(!required));
                        json!({"label":keyword,"kind":5,"detail":detail,"sortText":sort_text,
                               "textEdit":{"range":range,"newText":keyword}})
                    }
                })
                .collect()
        } else {
            if !prefix.starts_with("::") && !prefix.contains('/') {
                return None;
            }
            session.complete_spec_key(path, prefix, LIMIT + 1).into_iter().map(|key| {
                json!({"label":key,"kind":14,"detail":"Project spec","textEdit":{"range":range,"newText":key}})
            }).collect()
        }
    } else if let Some((qualifier, member)) = prefix.split_once('/')
        && qualifier != "clojure.core"
        && prefix != "/"
    {
        let require_alias = session.completion_require_alias(path, qualifier, offset);
        let instance = member.starts_with('.');
        let java_arity = site
            .written_arity
            .and_then(|count| count.checked_sub(usize::from(instance)));
        let java = if require_alias.is_none() {
            session
                .completion_java_class(path, qualifier)
                .and_then(|class| dependencies.matching_java(class, member, java_arity, LIMIT + 1))
        } else {
            None
        };
        if let Some(members) = java {
            let dot = if instance { "." } else { "" };
            members
                .into_iter()
                .map(|member| {
                    let label = format!("{qualifier}/{dot}{}", member.name);
                    let kind = match member.kind {
                        JavaMemberKind::Method => 2,
                        JavaMemberKind::Field => 5,
                        JavaMemberKind::Constant => 21,
                    };
                    let mut item = json!({"label":label,"kind":kind,"detail":member.detail(),
                    "textEdit":{"range":range,"newText":label}});
                    if let Some(arity) = java_arity {
                        let rank = u8::from(member.arity() != Some(arity));
                        item["sortText"] = json!(format!("{rank}{label}"));
                    }
                    item
                })
                .collect()
        } else if let Some(namespace) =
            session.completion_archive_namespace(path, qualifier, offset)
        {
            dependencies
                .matching(namespace, member, LIMIT + 1)
                .into_iter()
                .map(|export| {
                    let label = format!("{qualifier}/{}", export.name);
                    json!({"label":label,"kind":if export.callable {3} else {6},"detail":namespace,
                    "textEdit":{"range":range,"newText":label}})
                })
                .collect()
        } else {
            let namespace = session.completion_namespace_at(path, qualifier, offset);
            session
                .complete_qualified_var_at(path, prefix, offset, LIMIT + 1)
                .into_iter()
                .map(|name| {
                    let mut item =
                        json!({"label":name,"kind":6,"textEdit":{"range":range,"newText":name}});
                    if let Some(namespace) = namespace {
                        item["data"] =
                            json!({"parenoxSource":{"uri":uri,"label":name,"namespace":namespace}});
                        if require_alias.is_some() {
                            item["data"]["parenoxSource"]["offset"] = json!(offset);
                        }
                    }
                    item
                })
                .collect()
        }
    } else {
        let qualified = prefix.strip_prefix("clojure.core/");
        let locals = if qualified.is_none() {
            session.complete_local(path, site.range.start, prefix, LIMIT + 1)
        } else {
            Vec::new()
        };
        let core = CORE.iter().filter_map(|entry| {
            if !entry.name.starts_with(qualified.unwrap_or(prefix))
                || (qualified.is_none()
                    && (locals.iter().any(|local| local.name == entry.name)
                        || !session.core_completion_visible(path, entry.name, offset)))
            {
                return None;
            }
            let label = qualified.map_or_else(
                || entry.name.to_owned(),
                |_| format!("clojure.core/{}", entry.name),
            );
            let mut text = label.clone();
            let mut format = 1;
            if snippets && let (Some(template), Some(closed)) = (entry.template, site.empty_call) {
                text.push(' ');
                text.push_str(template);
                if !closed {
                    text.push(')');
                }
                format = 2;
            }
            Some(
                json!({"label":label,"kind":if format == 2 {15} else {3},"detail":entry.detail,
                "insertTextFormat":format,"textEdit":{"range":range,"newText":text}}),
            )
        });
        locals
            .iter()
            .map(|local| local_item(local, &range))
            .chain(core)
            .take(LIMIT + 1)
            .collect()
    };
    Some(completion_list(items, LIMIT))
}

fn completion_list(mut items: Vec<Value>, limit: usize) -> Value {
    let incomplete = items.len() > limit;
    items.truncate(limit);
    json!({"isIncomplete":incomplete,"items":items})
}

pub fn resolve_uri(item: &Value) -> Option<&str> {
    item.pointer("/data/parenoxSource/uri")?.as_str()
}

pub fn resolve(session: &Session, path: &str, mut item: Value) -> Value {
    if item
        .get("documentation")
        .is_some_and(|documentation| !documentation.is_null())
    {
        return item;
    }
    if let (Some(label), Some(data)) = (item["label"].as_str(), item.pointer("/data/parenoxSource"))
        && data["label"].as_str() == Some(label)
        && let Some(namespace) = data["namespace"].as_str()
        && let Some(offset) = data
            .get("offset")
            .map_or(Some(0), |offset| usize::try_from(offset.as_u64()?).ok())
        && let Some(documentation) =
            session.completion_documentation_at(path, label, namespace, offset)
    {
        item["documentation"] = json!({"kind":"plaintext","value":documentation});
    }
    item
}
