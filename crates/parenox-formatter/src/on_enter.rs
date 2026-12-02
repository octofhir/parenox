use super::{
    FormatOptions, FormatSnapshot, IndentContext, Language, SequenceIndent, SyntaxKind, SyntaxNode,
    is_top_level_comment, matching_close, reader, selection_survived_recovery,
};
use std::ops::Range;

/// Return an edit to the current line's indentation after Enter. The cursor
/// is a UTF-8 byte offset within that indentation. Missing collection
/// delimiters at EOF and isolated errors outside the current form are tolerated.
pub fn indent_after_enter(
    source: &str,
    language: Language,
    options: &FormatOptions,
    cursor: usize,
) -> Option<(Range<usize>, String)> {
    FormatSnapshot::new(source, language).indent_after_enter(options, cursor)
}

impl FormatSnapshot<'_> {
    pub fn indent_after_enter(
        &self,
        options: &FormatOptions,
        cursor: usize,
    ) -> Option<(Range<usize>, String)> {
        indent(self, options, cursor)
    }
}

fn indent(
    source: &FormatSnapshot<'_>,
    options: &FormatOptions,
    cursor: usize,
) -> Option<(Range<usize>, String)> {
    let start = source.get(..cursor)?.rfind(['\r', '\n'])? + 1;
    let tail = &source[start..];
    let end = start + tail.len() - tail.trim_start_matches([' ', '\t']).len();
    if cursor > end
        || source[end..]
            .chars()
            .next()
            .is_some_and(|ch| ch.is_whitespace() && !matches!(ch, '\r' | '\n'))
    {
        return None;
    }

    let syntax = source.syntax();
    // If the buffer is damaged, use the same top-level recovery boundaries
    // as range formatting before trusting the CST around this line.
    if !*source.enter_safe_everywhere.get_or_init(|| {
        let errors = &source.parsed().errors;
        errors.is_empty() || only_missing_closers(&syntax, errors, source.len())
    }) {
        let line_end = end
            + source[end..]
                .find(['\r', '\n'])
                .unwrap_or(source.len() - end);
        if !selection_survived_recovery(&syntax, &source.parsed().errors, &(start..line_end)) {
            return None;
        }
    }

    let indent = Location {
        source,
        options,
        start,
        end,
    }
    .inside(&syntax, IndentContext::for_language(source.language))?;

    // Whitespace between a lone CR and a lone LF is their only separator.
    // Never delete it, or insert indentation into an existing CRLF.
    if source.as_bytes()[start - 1] == b'\r'
        && (source.as_bytes().get(start) == Some(&b'\n')
            || indent == 0 && source.as_bytes().get(end) == Some(&b'\n'))
    {
        return None;
    }
    let old = &source[start..end];
    if old.len() == indent && old.bytes().all(|byte| byte == b' ') {
        return None;
    }
    Some((start..end, " ".repeat(indent)))
}

fn only_missing_closers(syntax: &SyntaxNode, errors: &[reader::ReadError], eof: usize) -> bool {
    use SyntaxKind::*;

    let [error] = errors else {
        return false;
    };
    if error.span.end.offset != eof {
        return false;
    }
    let mut origin = false;
    for element in syntax.descendants_with_tokens() {
        match element.kind() {
            ErrorToken => return false,
            Error => {
                let Some(node) = element.as_node() else {
                    return false;
                };
                if unclosed_prefix(node, eof).is_some() {
                    continue;
                }
                let Some(expected) = node
                    .first_child_or_token()
                    .and_then(|e| matching_close(e.kind()))
                else {
                    return false;
                };
                if usize::from(node.text_range().end()) != eof
                    || node
                        .last_child_or_token()
                        .is_some_and(|e| e.kind() == expected)
                {
                    return false;
                }
                origin |= usize::from(node.text_range().start()) == error.span.start.offset;
            }
            _ => {}
        }
    }
    origin
}

// An unfinished reader prefix is captured as Error. Recognize shapes whose
// operand also reaches EOF; only_missing_closers checks that operand.
fn unclosed_prefix(node: &SyntaxNode, eof: usize) -> Option<(SyntaxKind, SyntaxNode)> {
    use SyntaxKind::*;

    if node.kind() != Error || usize::from(node.text_range().end()) != eof {
        return None;
    }
    let mut elements = node.children_with_tokens();
    let marker = elements.next()?.into_token()?;
    let kind = match marker.kind() {
        QuoteMark => Quote,
        SyntaxQuoteMark => SyntaxQuote,
        UnquoteMark => Unquote,
        UnquoteSplicingMark => UnquoteSplicing,
        NamespacedMapMark => NamespacedMap,
        ConditionalMark => Conditional,
        _ => return None,
    };
    let operand = node.last_child_or_token()?.into_node()?;
    if operand.kind() != Error || usize::from(operand.text_range().end()) != eof {
        return None;
    }
    if kind == Conditional {
        let splicing = marker.text() == "#?@";
        if (splicing && !direct_sequence_item(node))
            || !complete_conditional_pairs(&operand, splicing)
        {
            return None;
        }
    }
    if kind == NamespacedMap {
        // Distinguish the braces of a simple namespaced map from an
        // unfinished form in place of its namespace.
        let before_map = operand.text_range().start();
        let mut namespace = elements
            .take_while(|element| element.text_range().start() < before_map)
            .filter(|element| !element.kind().is_trivia());
        let simple_namespace = match namespace.next() {
            None => marker.text() == "#::",
            // An auto-resolved alias may already be invalid before the map
            // starts. The formatter's preserving read does not resolve it.
            Some(name) => {
                marker.text() == "#:" && name.kind() == Symbol && namespace.next().is_none()
            }
        };
        if !simple_namespace || operand.first_child_or_token()?.kind() != OpenBrace {
            return None;
        }
    }
    Some((kind, operand))
}

// A splice needs surrounding elements to splice into. At EOF their
// enclosing list or vector is itself usually an unfinished CST node.
fn direct_sequence_item(node: &SyntaxNode) -> bool {
    use SyntaxKind::*;

    node.parent().is_some_and(|parent| {
        matches!(parent.kind(), List | Vector)
            || parent.kind() == Error
                && parent
                    .first_child_or_token()
                    .is_some_and(|part| matches!(part.kind(), OpenParen | OpenBracket))
    })
}

// After a finished branch, the next feature belongs one column past the
// table opener. Don't infer pairs from incomplete or reader-dependent items.
fn complete_conditional_pairs(table: &SyntaxNode, splicing: bool) -> bool {
    use SyntaxKind::*;

    let mut parts = table.children_with_tokens();
    if !parts.next().is_some_and(|part| part.kind() == OpenParen) {
        return false;
    }
    let mut items = parts.filter(|part| !part.kind().is_trivia());
    let mut saw_pair = false;
    while let Some(feature) = items.next() {
        if !feature.into_token().is_some_and(|token| {
            token.kind() == Keyword && matches!(token.text(), ":clj" | ":cljs" | ":default")
        }) || !items.next().is_some_and(|value| {
            if splicing {
                return matches!(value.kind(), List | Vector);
            }
            matches!(
                value.kind(),
                List | Vector
                    | Map
                    | Set
                    | AnonymousFunction
                    | Symbol
                    | Keyword
                    | String
                    | Character
                    | Number
                    | Boolean
                    | Nil
                    | Regex
                    | SymbolicNumber
            )
        }) {
            return false;
        }
        saw_pair = true;
    }
    saw_pair
}

struct Location<'a> {
    source: &'a str,
    options: &'a FormatOptions,
    start: usize,
    end: usize,
}

impl Location<'_> {
    fn inside(&self, node: &SyntaxNode, context: IndentContext) -> Option<usize> {
        use SyntaxKind::*;

        if node.kind() == Discard
            || self.options.preserve_comment_forms
                && context == IndentContext::Code
                && is_top_level_comment(node)
        {
            return None;
        }

        let context = context.in_prefix(node.kind());
        let opener = node.first_child_or_token().map(|e| e.kind());
        if node.kind() != Root && opener.and_then(matching_close).is_none() {
            if let Some((kind, operand)) = unclosed_prefix(node, self.source.len())
                && usize::from(operand.text_range().start()) < self.start
            {
                return self.inside(&operand, context.in_prefix(kind));
            }
            // Whitespace that belongs to a reader prefix is not a gap between
            // collection forms. Only visit a nested form already in progress.
            let child = node.children().find(|child| {
                usize::from(child.text_range().start()) < self.start
                    && usize::from(child.text_range().end()) > self.start
            })?;
            return self.inside(&child, context);
        }

        let opening_column = self.position(usize::from(node.text_range().start())).1;
        let call = context == IndentContext::Code
            && matches!(opener, Some(OpenParen | OpenAnonymousFunction));
        let mut indent = SequenceIndent::new(self.options, opening_column, call);
        for element in node.children_with_tokens() {
            let range = element.text_range();
            let start = usize::from(range.start());
            let end = usize::from(range.end());
            let kind = element.kind();
            if start >= self.end {
                return Some(if start == self.end {
                    indent.before(kind)
                } else {
                    indent.current
                });
            }
            // An unclosed collection can end exactly at the cursor on the
            // new blank line at EOF. That line still belongs to the collection.
            if end > self.start || kind == Error && end == self.start {
                if kind != Whitespace {
                    return self.inside(element.as_node()?, context);
                }
                if end > self.end {
                    return Some(indent.current);
                }
            }
            if kind != Whitespace {
                indent.observe(kind, &self.source[start..end], || self.position(start));
            }
        }
        Some(indent.current)
    }

    fn position(&self, offset: usize) -> (usize, usize) {
        let before = &self.source[..offset];
        let line = before.rfind(['\r', '\n']).map_or(0, |end| end + 1);
        (line, self.options.column(0, &before[line..]))
    }
}
