//! Completion for namespace and referral slots in a top-level ns form.
use std::collections::BTreeSet;

use parenox_analysis::Session;
use parenox_analysis::syntax::{SyntaxKind, SyntaxNode, SyntaxToken};
use serde_json::{Value, json};

use super::DependencyCompletions;
use super::ns_form::{clause, forms, token_text};

pub(super) enum Target {
    Namespace,
    Refer {
        namespace: String,
        referred: BTreeSet<String>,
    },
}

pub(super) fn target(token: &SyntaxToken) -> Option<Target> {
    if token.kind() != SyntaxKind::Symbol {
        return None;
    }
    let require_clause = |node| clause(node, ":require");
    let parent = token.parent()?;
    if require_clause(&parent) {
        return Some(Target::Namespace);
    }
    let enclosing = parent.parent()?;
    if require_clause(&enclosing) {
        let head = forms(&parent, SyntaxKind::OpenBracket)?.next()?;
        return (head.as_token() == Some(token)).then_some(Target::Namespace);
    }
    refer(&parent, Some(token))
}

/// Find an insertion point where both sides already separate tokens.
/// Editing an existing name goes through `target` instead.
pub(super) fn gap(root: &SyntaxNode, offset: usize) -> Option<Target> {
    use SyntaxKind::*;

    let offset = u32::try_from(offset).ok()?.into();
    let tokens = root.token_at_offset(offset);
    let left = tokens.clone().left_biased()?;
    if left.text_range().start() >= offset
        || !matches!(left.kind(), OpenBracket | OpenParen | Whitespace | Comma)
    {
        return None;
    }
    let parent = left.parent()?;
    if offset < root.text_range().end() {
        let right = tokens.right_biased()?;
        if right.text_range().end() <= offset
            || !matches!(right.kind(), CloseBracket | CloseParen | Whitespace | Comma)
            || right.parent().as_ref() != Some(&parent)
        {
            return None;
        }
    }

    if matches!(left.kind(), Whitespace | Comma)
        && clause(&parent, ":require")
        && forms(&parent, OpenParen)
            .and_then(|mut items| items.next())
            .is_some_and(|head| head.text_range().end() < offset)
    {
        return Some(Target::Namespace);
    }
    if parent
        .parent()
        .is_some_and(|enclosing| clause(&enclosing, ":require"))
        && forms(&parent, OpenBracket).is_some_and(|mut items| {
            items.next().is_none_or(|head| {
                matches!(
                    token_text(&head, Keyword),
                    Some(":as" | ":as-alias" | ":refer" | ":rename")
                ) && head.text_range().start() > offset
            })
        })
    {
        return Some(Target::Namespace);
    }
    refer(&parent, None)
}

fn refer(parent: &SyntaxNode, edited: Option<&SyntaxToken>) -> Option<Target> {
    use SyntaxKind::*;

    let names = forms(parent, OpenBracket).or_else(|| forms(parent, OpenParen))?;
    let enclosing = parent.parent()?;
    if !clause(&enclosing.parent()?, ":require") {
        return None;
    }
    let mut libspec = forms(&enclosing, OpenBracket)?;
    let namespace = libspec.next()?.into_token()?;
    if namespace.kind() != Symbol || namespace.text().contains('/') {
        return None;
    }
    while let (Some(key), Some(value)) = (libspec.next(), libspec.next()) {
        if value.as_node() == Some(parent) && token_text(&key, Keyword) == Some(":refer") {
            let mut referred = BTreeSet::new();
            for name in names {
                if let Some(symbol) = token_text(&name, Symbol) {
                    if edited.is_none_or(|token| name.as_token() != Some(token)) {
                        referred.insert(symbol.to_owned());
                    }
                } else if edited.is_none() {
                    // A recovered list can own an invalid token. Do not
                    // insert a name into a reference list we cannot classify.
                    return None;
                }
            }
            return Some(Target::Refer {
                namespace: namespace.text().to_owned(),
                referred,
            });
        }
    }
    None
}

pub(super) fn complete(
    session: &Session,
    path: &str,
    target: Target,
    prefix: &str,
    range: &Value,
    limit: usize,
    dependencies: &DependencyCompletions,
) -> Vec<Value> {
    let item = |name: &str, kind, detail: &str| json!({"label":name,"kind":kind,"detail":detail,"textEdit":{"range":range,"newText":name}});
    match target {
        Target::Namespace => session
            .complete_require_namespace(path, prefix, limit)
            .into_iter()
            .map(|name| item(name, 9, "Project namespace"))
            .collect(),
        Target::Refer {
            namespace,
            referred,
        } => {
            // Ask for enough matches to fill the limit even when names
            // from the same referral list are already in the result.
            let scan_limit = limit.saturating_add(referred.len());
            if let Some(names) = session.complete_require_refer(&namespace, prefix, scan_limit) {
                names
                    .into_iter()
                    .filter(|name| !referred.contains(*name))
                    .take(limit)
                    .map(|name| item(name, 6, &namespace))
                    .collect()
            } else {
                dependencies
                    .matching(&namespace, prefix, scan_limit)
                    .into_iter()
                    .filter(|export| !referred.contains(&export.name))
                    .take(limit)
                    .map(|export| {
                        item(
                            &export.name,
                            if export.callable { 3 } else { 6 },
                            &namespace,
                        )
                    })
                    .collect()
            }
        }
    }
}
