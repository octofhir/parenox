//! Symbols from the same source snapshot used by checks and navigation.
use crate::reader::Span;

use super::{FileCache, Session};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceSymbolKind {
    Namespace,
    Function,
    Macro,
    Test,
    Method,
    Protocol,
    Type,
    Variable,
    Spec,
}

#[derive(Clone, Copy, Debug)]
pub struct SourceSymbol<'a> {
    pub name: &'a str,
    pub kind: SourceSymbolKind,
    pub range: Span,
    pub selection: Span,
}

pub(super) struct StoredSymbol {
    name: Box<str>,
    kind: SourceSymbolKind,
    range: Span,
    selection: Span,
}

impl StoredSymbol {
    pub(super) fn new(symbol: SourceSymbol<'_>) -> Self {
        Self {
            name: symbol.name.into(),
            kind: symbol.kind,
            range: symbol.range,
            selection: symbol.selection,
        }
    }

    fn borrowed(&self) -> SourceSymbol<'_> {
        SourceSymbol {
            name: &self.name,
            kind: self.kind,
            range: self.range,
            selection: self.selection,
        }
    }
}

impl Session {
    pub fn document_symbols(&self, path: &str) -> Option<(&str, Vec<SourceSymbol<'_>>)> {
        let file = self
            .files
            .get(path)
            .filter(|file| file.snapshot == self.snapshot)?;
        outline(file)
    }

    pub fn project_symbols(&self) -> impl Iterator<Item = (&str, &str, SourceSymbol<'_>)> {
        self.files
            .iter()
            .filter_map(|(path, file)| {
                if file.snapshot != self.snapshot {
                    return None;
                }
                let (namespace, symbols) = outline(file)?;
                Some(
                    symbols
                        .into_iter()
                        .map(move |symbol| (path.as_str(), namespace, symbol)),
                )
            })
            .flatten()
    }
}

fn outline(file: &FileCache) -> Option<(&str, Vec<SourceSymbol<'_>>)> {
    if let Some(symbols) = &file.outline {
        let namespace = file.navigation_declarations()?.namespace();
        return Some((
            namespace,
            symbols.iter().map(StoredSymbol::borrowed).collect(),
        ));
    }
    let (declarations, forms) = file.navigation_source()?;
    Some((declarations.namespace(), declarations.outline(forms)))
}
