//! Explicit, data-only configuration for the built-in rules.

use parenox_frontend::reader::{Form, Kind, Position, ReadError, Span, read_edn};

use crate::{Code, Level};

const RULES: [Code; 7] = [
    Code::EmptyDo,
    Code::IdenticalIfLiterals,
    Code::ConstantIfTest,
    Code::UnusedBinding,
    Code::UnreachableDoTail,
    Code::ShadowedLetBinding,
    Code::DiscardedPureDoValue,
];

#[derive(Debug, Default)]
pub struct Config {
    levels: Vec<(Code, Option<Level>)>,
}

impl Config {
    /// Read one EDN map of built-in rule overrides. No code or tag handlers run.
    pub fn from_edn(source: &str) -> Result<Self, ReadError> {
        let forms = read_edn(source)?;
        let [root] = forms.as_slice() else {
            let start = Position {
                offset: 0,
                line: 1,
                column: 1,
            };
            let span = forms.get(1).map_or(Span { start, end: start }, |f| f.span);
            return Err(ReadError::invalid(
                span,
                "Expected one lint configuration map",
            ));
        };
        let Kind::Map(entries) = &root.kind else {
            return Err(ReadError::invalid(
                root.span,
                "Expected a lint configuration map",
            ));
        };
        let mut config = Self::default();
        for [key, rules] in entries.as_chunks::<2>().0 {
            match &key.kind {
                Kind::Keyword(name) if name == ":rules" => {
                    config.read_levels(rules)?;
                }
                _ => {
                    return Err(ReadError::invalid(
                        key.span,
                        "Unknown lint configuration key; expected :rules",
                    ));
                }
            }
        }
        Ok(config)
    }

    fn read_levels(&mut self, rules: &Form) -> Result<(), ReadError> {
        let Kind::Map(entries) = &rules.kind else {
            return Err(ReadError::invalid(
                rules.span,
                "Expected a map of rule levels",
            ));
        };
        for [key, value] in entries.as_chunks::<2>().0 {
            let Kind::Keyword(name) = &key.kind else {
                return Err(ReadError::invalid(key.span, "Expected a rule keyword"));
            };
            let Some(rule) = RULES
                .iter()
                .copied()
                .find(|rule| name.strip_prefix(':') == Some(rule.name()))
            else {
                return Err(ReadError::invalid(
                    key.span,
                    format!("Unknown lint rule {name}"),
                ));
            };
            let level = match &value.kind {
                Kind::Keyword(name) if name == ":off" => None,
                Kind::Keyword(name) if name == ":warning" => Some(Level::Warning),
                Kind::Keyword(name) if name == ":error" => Some(Level::Error),
                _ => {
                    return Err(ReadError::invalid(
                        value.span,
                        "Expected a rule level of :off, :warning or :error",
                    ));
                }
            };
            self.levels.push((rule, level));
        }
        Ok(())
    }

    pub(super) fn level(&self, code: Code) -> Option<Level> {
        if let Some((_, level)) = self.levels.iter().find(|(rule, _)| *rule == code) {
            return *level;
        }
        match code {
            Code::EmptyDo | Code::IdenticalIfLiterals => Some(Level::Warning),
            Code::ConstantIfTest
            | Code::UnusedBinding
            | Code::UnreachableDoTail
            | Code::ShadowedLetBinding
            | Code::DiscardedPureDoValue => None,
            Code::ReaderError | Code::ReaderUnsupported => Some(Level::Error),
        }
    }
}
