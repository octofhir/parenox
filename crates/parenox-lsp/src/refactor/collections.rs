use parenox_analysis::reader::{self, Conditionals};
use parenox_analysis::syntax::{SyntaxKind, SyntaxNode, SyntaxToken};
use serde_json::{Value, json};

use crate::text::{Lines, Position};

use super::threading::list_forms;
use super::{Command, REFACTOR_KIND, replace_node};

const CONDITIONAL_POLICIES: [Conditionals<'_>; 3] = [
    Conditionals::Select(":clj"),
    Conditionals::Select(":cljs"),
    Conditionals::SelectFeatures(&[":cljrs", ":rust"]),
];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Collection {
    List,
    Map,
    Vector,
    Set,
}

impl Collection {
    const ALL: [Self; 4] = [Self::Vector, Self::Set, Self::List, Self::Map];

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|collection| collection.name() == name)
    }

    fn name(self) -> &'static str {
        match self {
            Self::List => "list",
            Self::Map => "map",
            Self::Vector => "vector",
            Self::Set => "set",
        }
    }

    fn next(self) -> Self {
        match self {
            Self::List => Self::Map,
            Self::Map => Self::Vector,
            Self::Vector => Self::Set,
            Self::Set => Self::List,
        }
    }

    fn delimiters(self) -> (&'static str, char) {
        match self {
            Self::List => ("(", ')'),
            Self::Map => ("{", '}'),
            Self::Vector => ("[", ']'),
            Self::Set => ("#{", '}'),
        }
    }
}

struct Selected {
    node: SyntaxNode,
    kind: Collection,
    body_start: usize,
}

impl Selected {
    fn at(token: &SyntaxToken) -> Option<Self> {
        use SyntaxKind::*;
        let (kind, expected, closing) = match token.kind() {
            OpenParen => (Collection::List, List, CloseParen),
            OpenBrace => (Collection::Map, Map, CloseBrace),
            OpenBracket => (Collection::Vector, Vector, CloseBracket),
            OpenSet => (Collection::Set, Set, CloseBrace),
            _ => return None,
        };
        let node = token.parent()?;
        if node.kind() != expected
            || node.last_child_or_token()?.kind() != closing
            || node
                .parent()
                .is_some_and(|parent| matches!(parent.kind(), NamespacedMap | Conditional))
            || node
                .descendants_with_tokens()
                .any(|part| matches!(part.kind(), Error | ErrorToken))
        {
            return None;
        }
        Some(Self {
            node,
            kind,
            body_start: usize::from(token.text_range().end()),
        })
    }

    fn replacement(&self, source: &str, to: Collection) -> Option<String> {
        if self.kind == to
            || matches!(to, Collection::Map | Collection::Set) && is_spliced(&self.node)
        {
            return None;
        }
        let body = &source[self.body_start..usize::from(self.node.text_range().end()) - 1];
        let (opening, closing) = to.delimiters();
        // Unlike other collection openers, # can continue a reader token.
        // For example, :k[v] must become :k #{v}, not :k#{v}.
        let separator = if to == Collection::Set
            && let Some(left) = self.node.first_token()?.prev_token()
            && matches!(
                left.kind(),
                SyntaxKind::Symbol
                    | SyntaxKind::Keyword
                    | SyntaxKind::Character
                    | SyntaxKind::Boolean
                    | SyntaxKind::Nil
            ) {
            " "
        } else {
            ""
        };
        let replacement = format!("{separator}{opening}{body}{closing}");
        if matches!(to, Collection::Map | Collection::Set) {
            if self
                .node
                .descendants()
                .any(|node| node.kind() == SyntaxKind::Conditional)
            {
                for policy in CONDITIONAL_POLICIES {
                    reader::read_with(&replacement, policy).ok()?;
                }
            } else {
                reader::read(&replacement).ok()?;
            }
            if self.breaks_nested_splice(source, &replacement) {
                return None;
            }
        }
        Some(replacement)
    }

    fn breaks_nested_splice(&self, source: &str, replacement: &str) -> bool {
        let mut splices = self.node.ancestors().filter(is_splicing_conditional);
        splices.next();
        let Some(scope) = splices.last() else {
            return false;
        };

        // One splice can queue the feature or value read by another splice.
        // Let the reader check that queue in just the surrounding conditional;
        // the vector wrapper supplies the collection required by #?@.
        let scope = scope.text_range();
        let selected = self.node.text_range();
        let prefix = &source[usize::from(scope.start())..usize::from(selected.start())];
        let tail = &source[usize::from(selected.end())..usize::from(scope.end())];
        let after = format!("[{prefix}{replacement}{tail}]");
        let before = format!(
            "[{}]",
            &source[usize::from(scope.start())..usize::from(scope.end())]
        );
        CONDITIONAL_POLICIES.into_iter().any(|policy| {
            reader::read_with(&after, policy)
                .is_err_and(|error| error.kind == reader::ReadErrorKind::Invalid)
                && reader::read_with(&before, policy).is_ok()
        })
    }
}

fn is_splicing_conditional(node: &SyntaxNode) -> bool {
    node.kind() == SyntaxKind::Conditional
        && node.first_token().is_some_and(|mark| mark.text() == "#?@")
}

// A splicing conditional inserts each element of its selected list or vector.
// Metadata, a nonsplicing conditional and a direct syntax-quote unquote
// can pass the same value through.
fn is_spliced(node: &SyntaxNode) -> bool {
    use SyntaxKind::*;

    let mut value = node.clone();
    while let Some(parent) = value.parent() {
        match parent.kind() {
            Metadata if parent.last_child().as_ref() == Some(&value) => value = parent,
            Unquote
                if parent
                    .first_token()
                    .is_some_and(|mark| mark.kind() == UnquoteMark) =>
            {
                let Some(quoted) = parent.parent().filter(|node| node.kind() == SyntaxQuote) else {
                    return false;
                };
                value = quoted;
            }
            List => {
                let Some(owner) = parent.parent() else {
                    return false;
                };
                match owner.kind() {
                    Conditional if is_splicing_conditional(&owner) => return true,
                    Conditional => value = owner,
                    SyntaxQuote if explicit_unquote_value(&parent).as_ref() == Some(&value) => {
                        value = owner;
                    }
                    _ => return false,
                }
            }
            _ => return false,
        }
    }
    false
}

fn explicit_unquote_value(call: &SyntaxNode) -> Option<SyntaxNode> {
    let mut forms = list_forms(call, true)?;
    let head = forms.next()?.into_token()?;
    if head.kind() != SyntaxKind::Symbol || head.text() != "clojure.core/unquote" {
        return None;
    }
    forms.next()?.into_node()
}

pub(super) fn edit(
    lines: &Lines<'_>,
    token: &SyntaxToken,
    to: Option<Collection>,
) -> Option<Vec<Value>> {
    let selection = Selected::at(token)?;
    let new_text =
        selection.replacement(lines.source(), to.unwrap_or_else(|| selection.kind.next()))?;
    replace_node(lines, &selection.node, new_text)
}

pub(super) fn actions(
    lines: &Lines<'_>,
    token: &SyntaxToken,
    uri: &str,
    position: Position,
) -> Vec<Value> {
    let Some(selection) = Selected::at(token) else {
        return Vec::new();
    };
    Collection::ALL
        .into_iter()
        .filter(|kind| selection.replacement(lines.source(), *kind).is_some())
        .map(|kind| {
            let kind = kind.name();
            json!({
                "title":format!("Change coll to {kind}"), "kind":REFACTOR_KIND,
                "command":{
                    "title":"Change coll", "command":Command::ChangeCollection.name(),
                    "arguments":[uri, position.line, position.character, kind]
                }
            })
        })
        .collect()
}
