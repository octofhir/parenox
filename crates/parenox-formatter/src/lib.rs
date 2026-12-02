//! Layout-only formatting over the shared lossless reader.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::Path;

use parenox_frontend::reader::{self, ReadError};
use parenox_frontend::syntax::{SyntaxElement, SyntaxKind, SyntaxNode};

mod on_enter;
mod snapshot;
pub use on_enter::indent_after_enter;
pub use snapshot::FormatSnapshot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IndentRule {
    Block,
    Align,
    /// Align this many leading arguments, then use block indentation.
    BodyAfter(usize),
}

#[derive(Clone, Debug)]
pub struct FormatOptions {
    pub indent_width: u8,
    pub insert_final_newline: bool,
    /// Keep top-level Clojure `comment` forms as written.
    pub preserve_comment_forms: bool,
    pub indent_rules: BTreeMap<String, IndentRule>,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            indent_width: 2,
            insert_final_newline: true,
            preserve_comment_forms: false,
            indent_rules: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Language {
    Clojure,
    Edn,
}

impl Language {
    pub fn for_path(path: &Path) -> Option<Self> {
        match path.extension()?.to_str()? {
            "clj" | "cljc" | "cljs" => Some(Self::Clojure),
            "edn" => Some(Self::Edn),
            _ => None,
        }
    }
}

/// Format valid source without evaluating, reordering or rewriting forms.
/// Reader errors leave the input untouched; physical line breaks are preserved.
pub fn format(
    source: &str,
    language: Language,
    options: &FormatOptions,
) -> Result<String, ReadError> {
    FormatSnapshot::new(source, language).format(options)
}

/// Format only the physical lines in a byte range. The range must start and
/// end at line boundaries or EOF. Invalid and empty ranges leave the text
/// unchanged. Preceding lines retain their original layout as context. Reader
/// errors outside the selection are allowed only at safe top-level boundaries.
pub fn format_lines(
    source: &str,
    language: Language,
    options: &FormatOptions,
    range: Range<usize>,
) -> Result<String, ReadError> {
    FormatSnapshot::new(source, language).format_lines(options, range)
}

fn is_line_boundary(source: &str, at: usize) -> bool {
    at == 0
        || at == source.len()
        || match source.as_bytes()[at - 1] {
            b'\n' => true,
            b'\r' => source.as_bytes()[at] != b'\n',
            _ => false,
        }
}

fn format_layout(
    source: &FormatSnapshot<'_>,
    options: &FormatOptions,
    selection: Option<Range<usize>>,
) -> Result<String, ReadError> {
    let syntax = source.syntax();
    let errors = &source.parsed().errors;
    if let Some(error) = errors.first()
        && !selection
            .as_ref()
            .is_some_and(|range| selection_survived_recovery(&syntax, errors, range))
    {
        return Err(error.clone());
    }
    let mut layout = Layout {
        source,
        options,
        out: String::with_capacity(source.len()),
        line: 0,
        column: 0,
        selection,
    };
    layout.node(&syntax, IndentContext::for_language(source.language));
    if layout.selection.is_none()
        && options.insert_final_newline
        && !layout.out.is_empty()
        && !layout.out.ends_with(['\r', '\n'])
    {
        layout.out.push_str(newline(source));
    }
    Ok(layout.out)
}

fn selection_survived_recovery(
    syntax: &SyntaxNode,
    errors: &[ReadError],
    selection: &Range<usize>,
) -> bool {
    if errors.iter().any(|error| {
        let start = error.span.start.offset;
        let end = error.span.end.offset;
        selection.contains(&start) || (start < selection.start && selection.start < end)
    }) {
        return false;
    }

    let damaged = |element: &SyntaxElement| {
        matches!(element.kind(), SyntaxKind::Error | SyntaxKind::ErrorToken)
    };
    for form in syntax.children_with_tokens() {
        let range = form.text_range();
        if usize::from(range.start()) >= selection.end {
            break;
        }
        let invalid = damaged(&form)
            || form.as_node().is_some_and(|node| {
                node.descendants_with_tokens()
                    .any(|element| damaged(&element))
            });
        if invalid
            && (usize::from(range.end()) > selection.start || !is_isolated_reader_error(&form))
        {
            return false;
        }
    }
    true
}

fn is_isolated_reader_error(form: &SyntaxElement) -> bool {
    use SyntaxKind::*;

    let Some(node) = form.as_node().filter(|node| node.kind() == Error) else {
        return false;
    };
    let Some(first) = node.first_child_or_token() else {
        return false;
    };
    if first.kind() == ErrorToken {
        // A stray closer at the root cannot be a prefix for the next form.
        return first
            .as_token()
            .is_some_and(|token| matches!(token.text(), ")" | "]" | "}"))
            && first.text_range() == node.text_range();
    }
    // A malformed prefix, literal, or unclassified error may own part of
    // the recovered tail. Only resume after a proved outer delimiter.
    let Some(expected_close) = matching_close(first.kind()) else {
        return false;
    };
    node.last_child_or_token()
        .is_some_and(|last| last.kind() == expected_close)
}

fn newline(source: &str) -> &str {
    match source.find(['\r', '\n']) {
        Some(offset) if source[offset..].starts_with("\r\n") => "\r\n",
        Some(offset) if source.as_bytes()[offset] == b'\r' => "\r",
        _ => "\n",
    }
}

fn is_top_level_comment(node: &SyntaxNode) -> bool {
    use SyntaxKind::*;

    node.parent().is_some_and(|parent| parent.kind() == Root)
        && node
            .children_with_tokens()
            .skip(1) // Opening paren.
            .find(|child| !child.kind().is_trivia() && child.kind() != Discard)
            .and_then(SyntaxElement::into_token)
            .is_some_and(|head| {
                head.kind() == Symbol
                    && matches!(
                        head.text(),
                        "comment" | "clojure.core/comment" | "cljs.core/comment"
                    )
            })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum IndentContext {
    Code,
    Quoted,
    SyntaxQuote(usize),
}

impl IndentContext {
    fn for_language(language: Language) -> Self {
        match language {
            Language::Clojure => Self::Code,
            Language::Edn => Self::Quoted,
        }
    }

    fn in_prefix(self, kind: SyntaxKind) -> Self {
        use SyntaxKind::{Quote, SyntaxQuote, Unquote, UnquoteSplicing};

        match (self, kind) {
            // Within a syntax quote, plain quote is part of the template and
            // does not stop an unquote from reaching that template.
            (Self::Quoted, _) | (Self::Code, Quote) => Self::Quoted,
            (Self::Code, SyntaxQuote) => Self::SyntaxQuote(1),
            (Self::SyntaxQuote(depth), SyntaxQuote) => Self::SyntaxQuote(depth + 1),
            (Self::SyntaxQuote(1), Unquote | UnquoteSplicing) => Self::Code,
            (Self::SyntaxQuote(depth), Unquote | UnquoteSplicing) => Self::SyntaxQuote(depth - 1),
            _ => self,
        }
    }
}

struct Layout<'a> {
    source: &'a str,
    options: &'a FormatOptions,
    out: String,
    line: usize,
    column: usize,
    selection: Option<Range<usize>>,
}

impl<'a> Layout<'a> {
    fn node(&mut self, node: &SyntaxNode, context: IndentContext) {
        match node.kind() {
            SyntaxKind::Root => self.sequence(node, false, context),
            SyntaxKind::List
                if self.options.preserve_comment_forms
                    && context == IndentContext::Code
                    && is_top_level_comment(node) =>
            {
                self.verbatim(node);
            }
            SyntaxKind::List | SyntaxKind::AnonymousFunction => self.sequence(node, true, context),
            SyntaxKind::Vector | SyntaxKind::Map | SyntaxKind::Set => {
                self.sequence(node, false, context)
            }
            SyntaxKind::Discard | SyntaxKind::Error => self.verbatim(node),
            kind => {
                // A prefix can require adjacency to its operand. Keep its own
                // tokens intact and only format collections inside the node.
                let context = context.in_prefix(kind);
                for element in node.children_with_tokens() {
                    self.element(element, context);
                }
            }
        }
    }

    fn verbatim(&mut self, node: &SyntaxNode) {
        let range = node.text_range();
        self.push(&self.source[usize::from(range.start())..usize::from(range.end())]);
    }

    fn element(&mut self, element: SyntaxElement, context: IndentContext) {
        match element {
            SyntaxElement::Node(node) => self.node(&node, context),
            SyntaxElement::Token(token) => self.push(token.text()),
        }
    }

    fn sequence(&mut self, node: &SyntaxNode, call: bool, context: IndentContext) {
        use SyntaxKind::*;

        let mut indent = SequenceIndent::new(
            self.options,
            self.column,
            call && context == IndentContext::Code,
        );
        let mut previous = None;
        let mut whitespace = None;
        for element in node.children_with_tokens() {
            let kind = element.kind();
            if kind == Whitespace {
                whitespace = Some(self.text(&element));
                continue;
            }
            self.gap_at(
                whitespace.take().unwrap_or_default(),
                previous,
                Some(kind),
                indent.before(kind),
                usize::from(element.text_range().start()),
            );
            indent.observe(kind, self.text(&element), || (self.line, self.column));
            self.element(element, context);
            previous = Some(kind);
        }
        self.gap_at(
            whitespace.unwrap_or_default(),
            previous,
            None,
            0,
            usize::from(node.text_range().end()),
        );
    }

    fn text(&self, element: &SyntaxElement) -> &'a str {
        let range = element.text_range();
        &self.source[usize::from(range.start())..usize::from(range.end())]
    }

    fn gap_at(
        &mut self,
        whitespace: &str,
        previous: Option<SyntaxKind>,
        next: Option<SyntaxKind>,
        indent: usize,
        at: usize,
    ) {
        let Some(selection) = &self.selection else {
            self.gap(whitespace, previous, next, indent);
            return;
        };
        let start = at - whitespace.len();
        let selected_start = selection.start.clamp(start, at) - start;
        let selected_end = selection.end.clamp(start, at) - start;
        let next = next.filter(|_| selection.contains(&at));
        if selected_start == selected_end && next.is_none() {
            self.push(whitespace);
            return;
        }

        let prefix = &whitespace[..selected_start];
        let middle = &whitespace[selected_start..selected_end];
        let suffix = &whitespace[selected_end..];
        self.push(prefix);
        if prefix.ends_with(['\r', '\n']) && !middle.contains(['\r', '\n']) {
            if next.is_some() {
                self.spaces(indent);
            }
        } else {
            self.gap(middle, previous, next, indent);
        }
        self.push(suffix);
    }

    fn gap(
        &mut self,
        whitespace: &str,
        previous: Option<SyntaxKind>,
        right: Option<SyntaxKind>,
        indent: usize,
    ) {
        use SyntaxKind::*;
        if whitespace.contains(['\r', '\n']) {
            let mut previous_cr = None;
            for (offset, byte) in whitespace
                .bytes()
                .enumerate()
                .filter(|&(_, byte)| matches!(byte, b'\r' | b'\n'))
            {
                // A CR can come from an adjacent character literal, a
                // preserved range prefix, or this gap itself. Preserve a
                // separating space if dropping it would merge two breaks.
                let originally_adjacent = previous_cr.map_or(offset == 0, |cr| cr + 1 == offset);
                if byte == b'\n' && !originally_adjacent && self.out.ends_with('\r') {
                    self.out.push(' ');
                }
                self.out.push(char::from(byte));
                previous_cr = (byte == b'\r').then_some(offset);
            }
            self.line += 1;
            self.column = 0;
            if right.is_some() {
                self.spaces(indent);
            }
        } else if self.column != 0
            && previous.is_some()
            && !matches!(
                previous,
                Some(OpenParen | OpenAnonymousFunction | OpenBrace | OpenBracket | OpenSet)
            )
            && !matches!(
                right,
                None | Some(CloseParen | CloseBrace | CloseBracket | Comma)
            )
        {
            self.spaces(1);
        }
    }

    fn spaces(&mut self, count: usize) {
        self.out.extend(std::iter::repeat_n(' ', count));
        self.column += count;
    }

    fn push(&mut self, text: &str) {
        self.out.push_str(text);
        // Only the last line's column matters. Track whether an alignment
        // anchor is still on that line without scanning content line by line.
        let tail = if let Some(offset) = text.rfind(['\r', '\n']) {
            self.line += 1;
            self.column = 0;
            &text[offset + 1..]
        } else {
            text
        };
        self.column = self.options.column(self.column, tail);
    }
}

fn matching_close(kind: SyntaxKind) -> Option<SyntaxKind> {
    use SyntaxKind::*;
    Some(match kind {
        OpenParen | OpenAnonymousFunction => CloseParen,
        OpenBracket => CloseBracket,
        OpenBrace | OpenSet => CloseBrace,
        _ => return None,
    })
}

struct SequenceIndent<'a> {
    options: &'a FormatOptions,
    opening_column: usize,
    call: bool,
    current: usize,
    forms: usize,
    align: Option<usize>,
    body_after: Option<usize>,
}

impl<'a> SequenceIndent<'a> {
    fn new(options: &'a FormatOptions, opening_column: usize, call: bool) -> Self {
        Self {
            options,
            opening_column,
            call,
            current: 0,
            forms: 0,
            align: None,
            body_after: None,
        }
    }

    fn before(&self, kind: SyntaxKind) -> usize {
        if matches!(
            kind,
            SyntaxKind::CloseParen | SyntaxKind::CloseBrace | SyntaxKind::CloseBracket
        ) {
            self.opening_column
        } else {
            self.current
        }
    }

    fn observe(&mut self, kind: SyntaxKind, text: &str, position: impl FnOnce() -> (usize, usize)) {
        use SyntaxKind::*;

        if matching_close(kind).is_some() {
            let (_, column) = position();
            self.current = self.options.column(column, text);
        } else if !matches!(
            kind,
            Comment | Comma | Discard | CloseParen | CloseBrace | CloseBracket
        ) {
            if self.call && self.forms == 0 && kind == Symbol {
                self.current = self.opening_column + self.options.width();
                match self.options.rule(text) {
                    IndentRule::Block | IndentRule::BodyAfter(0) => {}
                    IndentRule::Align => self.align = Some(position().0),
                    IndentRule::BodyAfter(count) => {
                        self.align = Some(position().0);
                        self.body_after = Some(count);
                    }
                }
            } else if self.forms == 1
                && let Some(anchor) = self.align
            {
                let (line, column) = position();
                if anchor == line {
                    self.current = column;
                }
            }
            // `forms` counts the head, so its current value is the
            // one-based position of this argument, before incrementing.
            if self.body_after == Some(self.forms) {
                self.current = self.opening_column + self.options.width();
            }
            self.forms += 1;
        }
    }
}

impl FormatOptions {
    fn width(&self) -> usize {
        usize::from(self.indent_width.max(1))
    }

    fn column(&self, start: usize, text: &str) -> usize {
        text.chars().fold(start, |column, ch| {
            column
                + if ch == '\t' {
                    self.width() - column % self.width()
                } else {
                    1
                }
        })
    }

    fn rule(&self, raw: &str) -> IndentRule {
        if let Some(&rule) = self.indent_rules.get(raw) {
            return rule;
        }
        let core = raw.strip_prefix("clojure.core/").unwrap_or(raw);
        let test = raw.strip_prefix("clojure.test/").unwrap_or(raw);
        if matches!(
            core,
            "ns" | "def"
                | "defn"
                | "defn-"
                | "defmacro"
                | "defmulti"
                | "defmethod"
                | "defprotocol"
                | "defrecord"
                | "deftype"
                | "defonce"
                | "fn"
                | "fn*"
                | "let"
                | "let*"
                | "letfn"
                | "loop"
                | "loop*"
                | "binding"
                | "with-open"
                | "with-redefs"
                | "if"
                | "if-not"
                | "if-let"
                | "if-some"
                | "when"
                | "when-not"
                | "when-let"
                | "when-some"
                | "when-first"
                | "cond"
                | "case"
                | "try"
                | "catch"
                | "finally"
                | "do"
                | "for"
                | "doseq"
                | "dotimes"
                | "comment"
                | "->"
                | "->>"
                | "some->"
                | "some->>"
                | "cond->"
                | "cond->>"
                | "as->"
        ) || matches!(test, "deftest" | "testing" | "are" | "use-fixtures")
        {
            IndentRule::Block
        } else {
            IndentRule::Align
        }
    }
}
