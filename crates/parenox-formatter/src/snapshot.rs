use std::borrow::Cow;
use std::cell::OnceCell;
use std::ops::{Deref, Range};

use super::{
    FormatOptions, Language, ReadError, SyntaxNode, format_layout, is_line_boundary, reader,
};

/// Source text and its lazily parsed CST. Repeated syntax operations can share
/// a snapshot without ever passing ranges from a different source revision.
pub struct FormatSnapshot<'a> {
    source: Cow<'a, str>,
    pub(super) language: Language,
    parse: OnceCell<reader::Parse>,
    pub(super) enter_safe_everywhere: OnceCell<bool>,
}

impl<'a> FormatSnapshot<'a> {
    pub fn new(source: impl Into<Cow<'a, str>>, language: Language) -> Self {
        Self {
            source: source.into(),
            language,
            parse: OnceCell::new(),
            enter_safe_everywhere: OnceCell::new(),
        }
    }

    pub fn replace_text(&mut self, source: String) {
        *self = Self::new(source, self.language);
    }

    pub fn set_language(&mut self, language: Language) {
        if self.language != language {
            self.language = language;
            self.parse.take();
            self.enter_safe_everywhere.take();
        }
    }

    pub fn syntax(&self) -> SyntaxNode {
        self.parsed().syntax()
    }

    /// Reuse a compatible read from the checker for this exact source.
    pub fn adopt_checked_syntax(&self, syntax: reader::EditorSyntax) {
        if self.language == Language::Clojure
            && self.parse.get().is_none()
            && let Some(parse) = syntax.for_source(self)
        {
            let _ = self.parse.set(parse);
        }
    }

    pub(super) fn parsed(&self) -> &reader::Parse {
        self.parse.get_or_init(|| match self.language {
            Language::Clojure => reader::parse(self),
            Language::Edn => reader::parse_edn(self),
        })
    }

    pub fn format(&self, options: &FormatOptions) -> Result<String, ReadError> {
        format_layout(self, options, None)
    }

    pub fn format_lines(
        &self,
        options: &FormatOptions,
        range: Range<usize>,
    ) -> Result<String, ReadError> {
        if self.get(range.clone()).is_none()
            || range.is_empty()
            || !is_line_boundary(self, range.start)
            || !is_line_boundary(self, range.end)
        {
            return Ok(self.to_string());
        }
        format_layout(self, options, Some(range))
    }
}

impl Deref for FormatSnapshot<'_> {
    type Target = str;

    fn deref(&self) -> &Self::Target {
        self.source.as_ref()
    }
}
