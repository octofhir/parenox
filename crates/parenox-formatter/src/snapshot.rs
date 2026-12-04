use std::borrow::Cow;
use std::cell::OnceCell;
use std::ops::{Deref, Range};
use std::sync::Arc;

use super::{
    FormatOptions, Language, ReadError, SyntaxNode, format_layout, is_line_boundary, reader,
};

/// Source text and its lazily parsed CST. Repeated syntax operations can share
/// a snapshot without ever passing ranges from a different source revision.
pub struct FormatSnapshot<'a> {
    source: Text<'a>,
    pub(super) language: Language,
    parse: OnceCell<reader::Parse>,
    pub(super) enter_safe_everywhere: OnceCell<bool>,
}

enum Text<'a> {
    Borrowed(&'a str),
    Shared(Arc<str>),
}

impl<'a> FormatSnapshot<'a> {
    pub fn new(source: impl Into<Cow<'a, str>>, language: Language) -> Self {
        let source = match source.into() {
            Cow::Borrowed(text) => Text::Borrowed(text),
            Cow::Owned(text) => Text::Shared(text.into()),
        };
        Self::from_source(source, language)
    }

    pub fn with_shared_source(source: Arc<str>, language: Language) -> Self {
        Self::from_source(Text::Shared(source), language)
    }

    fn from_source(source: Text<'a>, language: Language) -> Self {
        Self {
            source,
            language,
            parse: OnceCell::new(),
            enter_safe_everywhere: OnceCell::new(),
        }
    }

    pub fn shared_source(&self) -> Option<&Arc<str>> {
        match &self.source {
            Text::Borrowed(_) => None,
            Text::Shared(text) => Some(text),
        }
    }

    pub fn replace_text(&mut self, source: String) {
        let source = self
            .shared_source()
            .filter(|text| text.as_ref() == source)
            .cloned()
            .unwrap_or_else(|| source.into());
        *self = Self::with_shared_source(source, self.language);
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
        match &self.source {
            Text::Borrowed(text) => text,
            Text::Shared(text) => text,
        }
    }
}
