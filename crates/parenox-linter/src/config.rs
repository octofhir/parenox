//! Explicit, data-only configuration for the built-in rules.

use std::collections::BTreeMap;

use parenox_frontend::reader::{Form, Kind, Position, ReadError, Span, read_edn};

use crate::{Code, Level};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum CljcBranches {
    #[default]
    Clj,
    Cljs,
    Both,
}

#[derive(Debug, Default)]
pub struct Config {
    levels: Vec<RuleLevel>,
    namespace_levels: BTreeMap<String, Vec<RuleLevel>>,
    pub(super) macro_bodies: BTreeMap<String, BTreeMap<String, usize>>,
    pub(super) cljc_branches: CljcBranches,
}

type RuleLevel = (Code, Option<Level>);

#[derive(Clone, Copy)]
pub(super) struct RuleLevels<'a> {
    global: &'a [RuleLevel],
    namespace: &'a [RuleLevel],
}

impl Config {
    /// Read one EDN map of lint settings. No code or tag handlers run.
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
        for [key, value] in entries.as_chunks::<2>().0 {
            match &key.kind {
                Kind::Keyword(name) if name == ":rules" => {
                    config.levels = read_levels(value)?;
                }
                Kind::Keyword(name) if name == ":namespace-rules" => {
                    config.read_namespace_rules(value)?;
                }
                Kind::Keyword(name) if name == ":macro-body-after" => {
                    config.read_macro_bodies(source, value)?;
                }
                Kind::Keyword(name) if name == ":cljc-branches" => {
                    config.cljc_branches = match &value.kind {
                        Kind::Keyword(name) if name == ":clj" => CljcBranches::Clj,
                        Kind::Keyword(name) if name == ":cljs" => CljcBranches::Cljs,
                        Kind::Keyword(name) if name == ":both" => CljcBranches::Both,
                        _ => {
                            return Err(ReadError::invalid(
                                value.span,
                                "Expected :cljc-branches to be :clj, :cljs or :both",
                            ));
                        }
                    };
                }
                _ => {
                    return Err(ReadError::invalid(
                        key.span,
                        "Unknown lint configuration key; expected :rules, :namespace-rules, :macro-body-after or :cljc-branches",
                    ));
                }
            }
        }
        Ok(config)
    }

    fn read_macro_bodies(&mut self, source: &str, macros: &Form) -> Result<(), ReadError> {
        let Kind::Map(entries) = &macros.kind else {
            return Err(ReadError::invalid(
                macros.span,
                "Expected a map of macro body offsets",
            ));
        };
        for [key, value] in entries.as_chunks::<2>().0 {
            let qualified = if let Kind::Symbol(symbol) = &key.kind {
                symbol.split_once('/').filter(|(namespace, name)| {
                    !namespace.is_empty()
                        && !name.is_empty()
                        && (*name == "/" || !name.contains('/'))
                })
            } else {
                None
            };
            let Some((namespace, name)) = qualified else {
                return Err(ReadError::invalid(
                    key.span,
                    "Expected a qualified macro symbol",
                ));
            };
            if matches!(namespace, "clojure.core" | "clojure.test") {
                return Err(ReadError::invalid(
                    key.span,
                    "Cannot configure a built-in macro namespace",
                ));
            }
            let text = &source[value.span.start.offset..value.span.end.offset];
            let offset = (matches!(&value.kind, Kind::Number)
                && (text == "0" || !text.starts_with('0'))
                && text.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| text.parse().ok())
            .flatten()
            .ok_or_else(|| {
                ReadError::invalid(
                    value.span,
                    "Expected a nonnegative decimal macro body offset",
                )
            })?;
            self.macro_bodies
                .entry(namespace.into())
                .or_default()
                .insert(name.into(), offset);
        }
        Ok(())
    }

    fn read_namespace_rules(&mut self, namespaces: &Form) -> Result<(), ReadError> {
        let Kind::Map(entries) = &namespaces.kind else {
            return Err(ReadError::invalid(
                namespaces.span,
                "Expected a map from namespace symbols to rule levels",
            ));
        };
        for [key, value] in entries.as_chunks::<2>().0 {
            let name = match &key.kind {
                Kind::Symbol(name) if !name.contains('/') => name,
                _ => {
                    return Err(ReadError::invalid(
                        key.span,
                        "Expected an unqualified namespace symbol",
                    ));
                }
            };
            self.namespace_levels
                .insert(name.clone(), read_levels(value)?);
        }
        Ok(())
    }

    pub(super) fn has_namespace_rules(&self) -> bool {
        !self.namespace_levels.is_empty()
    }

    pub(super) fn levels(&self, namespace: Option<&str>) -> RuleLevels<'_> {
        RuleLevels {
            global: &self.levels,
            namespace: namespace
                .and_then(|name| self.namespace_levels.get(name))
                .map_or(&[], Vec::as_slice),
        }
    }
}

fn read_levels(rules: &Form) -> Result<Vec<RuleLevel>, ReadError> {
    let Kind::Map(entries) = &rules.kind else {
        return Err(ReadError::invalid(
            rules.span,
            "Expected a map of rule levels",
        ));
    };
    let mut levels = Vec::new();
    for [key, value] in entries.as_chunks::<2>().0 {
        let Kind::Keyword(name) = &key.kind else {
            return Err(ReadError::invalid(key.span, "Expected a rule keyword"));
        };
        let Some(rule) = Code::ALL
            .iter()
            .copied()
            .filter(|rule| !matches!(rule, Code::ReaderError | Code::ReaderUnsupported))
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
        levels.push((rule, level));
    }
    Ok(levels)
}

impl RuleLevels<'_> {
    pub(super) fn level(&self, code: Code) -> Option<Level> {
        if let Some((_, level)) = self
            .namespace
            .iter()
            .chain(self.global)
            .find(|(rule, _)| *rule == code)
        {
            return *level;
        }
        match code {
            Code::EmptyDo | Code::IdenticalIfLiterals => Some(Level::Warning),
            Code::ConstantIfTest
            | Code::UnusedBinding
            | Code::UnreachableDoTail
            | Code::ShadowedLetBinding
            | Code::DiscardedPureDoValue
            | Code::UnusedAlias
            | Code::DuplicateRefer
            | Code::DocstringLeadingTrailingWhitespace
            | Code::SingleKeyIn
            | Code::ReduceWithoutInit => None,
            Code::ReaderError | Code::ReaderUnsupported => Some(Level::Error),
        }
    }
}
