//! Links for simple, directly written `ns` requires.
use parenox_analysis::syntax::{SyntaxElement, SyntaxKind, SyntaxNode, SyntaxToken};
use serde_json::{Value, json};

use crate::text::Lines;

pub fn namespace_requires(
    source: &str,
    syntax: &SyntaxNode,
    portable: bool,
    mut target: impl FnMut(&str, usize) -> Option<String>,
) -> Vec<Value> {
    // Never recover a namespace declaration after a malformed earlier read.
    let Some(namespace) = syntax
        .children_with_tokens()
        .take_while(|part| !matches!(part.kind(), SyntaxKind::Error | SyntaxKind::ErrorToken))
        .find_map(namespace_declaration)
    else {
        return Vec::new();
    };
    let lines = Lines::new(source);
    let mut resolve = |spec| {
        let name = simple_library_name(spec)?;
        let start = usize::from(name.text_range().start());
        // The checked resolver owns JVM branch selection. An inactive
        // slot or a name absent from the source index has no destination.
        let target = target(name.text(), start)?;
        let end = usize::from(name.text_range().end());
        Some(
            json!({"range":{"start":lines.position(start)?,"end":lines.position(end)?},"target":target}),
        )
    };
    let mut links = Vec::new();
    let mut visit_clause = |clause| {
        let Some(clause) = require_clause(clause) else {
            return;
        };
        for spec in forms(&clause).skip(1) {
            if portable && spec.kind() == SyntaxKind::Conditional {
                links.extend(
                    conditional_forms(spec)
                        .into_iter()
                        .flatten()
                        .filter_map(&mut resolve),
                );
            } else {
                links.extend(resolve(spec));
            }
        }
    };
    for clause in forms(&namespace).skip(2) {
        if portable && clause.kind() == SyntaxKind::Conditional {
            for candidate in conditional_forms(clause).into_iter().flatten() {
                visit_clause(candidate);
            }
        } else {
            visit_clause(clause);
        }
    }
    links
}

fn namespace_declaration(part: SyntaxElement) -> Option<SyntaxNode> {
    use SyntaxKind::*;

    let node = without_metadata(part)?
        .into_node()
        .filter(|node| node.kind() == List)?;
    let mut parts = forms(&node);
    let head = without_metadata(parts.next()?)?.into_token()?;
    let name = without_metadata(parts.next()?)?;
    (head.kind() == Symbol
        && matches!(head.text(), "ns" | "clojure.core/ns")
        && name.kind() == Symbol)
        .then_some(node)
}

fn require_clause(part: SyntaxElement) -> Option<SyntaxNode> {
    let node = part
        .into_node()
        .filter(|node| node.kind() == SyntaxKind::List)?;
    let head = without_metadata(forms(&node).next()?)?.into_token()?;
    (head.kind() == SyntaxKind::Keyword && head.text() == ":require").then_some(node)
}

fn conditional_forms(part: SyntaxElement) -> Option<Vec<SyntaxElement>> {
    use SyntaxKind::*;

    let conditional = part.into_node()?;
    let marker = conditional.first_child_or_token()?.into_token()?;
    let splicing = match (marker.kind(), marker.text()) {
        (ConditionalMark, "#?") => false,
        (ConditionalMark, "#?@") => true,
        _ => return None,
    };
    let table = conditional
        .last_child_or_token()?
        .into_node()
        .filter(|node| node.kind() == List)?;
    let mut parts = forms(&table);
    let mut candidates = Vec::new();
    while let Some(feature) = parts.next() {
        let feature = feature
            .into_token()
            .filter(|token| token.kind() == Keyword)?;
        if matches!(feature.text(), ":else" | ":none") {
            return None;
        }
        let value = parts.next()?;
        if splicing {
            let body = value
                .into_node()
                .filter(|node| matches!(node.kind(), Vector | List))?;
            candidates.extend(forms(&body));
        } else {
            candidates.push(value);
        }
    }
    Some(candidates)
}

fn simple_library_name(part: SyntaxElement) -> Option<SyntaxToken> {
    use SyntaxKind::*;

    let part = without_metadata(part)?;
    let name = if part.kind() == Vector {
        let mut parts = forms(part.as_node()?);
        let name = parts.next()?;
        // A second library name or nested libspec denotes a prefix vector.
        if parts
            .next()
            .is_some_and(|part| without_metadata(part).is_none_or(|part| part.kind() != Keyword))
        {
            return None;
        }
        name
    } else {
        part
    };
    let token = without_metadata(name)?.into_token()?;
    (token.kind() == Symbol && !token.text().contains('/')).then_some(token)
}

fn forms(node: &SyntaxNode) -> impl Iterator<Item = SyntaxElement> + use<> {
    use SyntaxKind::*;
    node.children_with_tokens().filter(|part| {
        !part.kind().is_trivia()
            && !matches!(
                part.kind(),
                OpenParen | CloseParen | OpenBracket | CloseBracket | Discard
            )
    })
}

fn without_metadata(mut part: SyntaxElement) -> Option<SyntaxElement> {
    while part.kind() == SyntaxKind::Metadata {
        part = part.into_node()?.last_child_or_token()?;
    }
    Some(part)
}
