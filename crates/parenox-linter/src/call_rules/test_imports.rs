//! Resolve only the stock clojure.test forms understood by the lint walk.

use std::collections::{BTreeMap, BTreeSet};

use parenox_frontend::reader::{Form, Kind};

const TEST_NS: &str = "clojure.test";

#[derive(Clone, Copy)]
pub(super) enum TestForm {
    DefTest,
    Testing,
    Is,
}

#[derive(Default)]
pub(super) struct TestImports<'a> {
    loaded: bool,
    aliases: BTreeMap<&'a str, bool>,
    refers: BTreeMap<&'a str, bool>,
}

impl<'a> TestImports<'a> {
    pub(super) fn from_clauses(
        clauses: &'a [Form],
        bare_is_visible: bool,
        body_names: &BTreeSet<&str>,
    ) -> Self {
        // A visible extension of assert-expr can reinterpret predicate forms.
        if body_names.contains("assert-expr") {
            return Self::default();
        }
        let mut imports = Self::default();
        for clause in clauses {
            let Kind::List(items) = &clause.without_metadata().kind else {
                return Self::default();
            };
            let Some((head, specs)) = items.split_first() else {
                return Self::default();
            };
            match head.keyword() {
                Some(":require") => {}
                // These can add another name or qualifier outside the flat
                // :require shapes recognized here.
                Some(":use" | ":use-macros" | ":require-macros" | ":refer" | ":import") => {
                    return Self::default();
                }
                _ => continue,
            }
            for spec in specs {
                if spec.symbol() == Some(TEST_NS) {
                    imports.loaded = true;
                }
                let Some((lib, options)) = spec.vector().and_then(<[_]>::split_first) else {
                    continue;
                };
                let (options, []) = options.as_chunks::<2>() else {
                    return Self::default();
                };
                if options
                    .iter()
                    .any(|[key, _]| !matches!(key.keyword(), Some(":as" | ":as-alias" | ":refer")))
                {
                    return Self::default();
                }
                let stock = lib.symbol() == Some(TEST_NS)
                    && !options
                        .iter()
                        .any(|[key, _]| key.keyword() == Some(":as-alias"));
                imports.loaded |= stock;
                for [key, value] in options {
                    match key.keyword() {
                        Some(":as" | ":as-alias") => {
                            if let Some(alias) = value.symbol() {
                                record(&mut imports.aliases, alias, stock);
                            }
                        }
                        Some(":refer") if bare_is_visible => {
                            if let Some(symbols) = value.vector() {
                                for symbol in symbols.iter().filter_map(Form::symbol) {
                                    record(
                                        &mut imports.refers,
                                        symbol,
                                        stock && !body_names.contains(symbol),
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        imports
    }

    pub(super) fn resolve(&self, spelling: &str) -> Option<TestForm> {
        let name = if let Some((prefix, name)) = spelling.split_once('/') {
            let stock = self
                .aliases
                .get(prefix)
                .copied()
                .unwrap_or(prefix == TEST_NS && self.loaded);
            stock.then_some(name)?
        } else {
            (self.refers.get(spelling) == Some(&true)).then_some(spelling)?
        };
        match name {
            "deftest" => Some(TestForm::DefTest),
            "testing" => Some(TestForm::Testing),
            "is" => Some(TestForm::Is),
            _ => None,
        }
    }
}

fn record<'a>(bindings: &mut BTreeMap<&'a str, bool>, spelling: &'a str, stock: bool) {
    // Refuse to pick a winner if two libspecs introduce the same name.
    bindings
        .entry(spelling)
        .and_modify(|trusted| *trusted = false)
        .or_insert(stock);
}
