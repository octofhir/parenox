//! Resolve only explicit macro body models and their static JVM qualifiers.

use std::collections::{BTreeMap, BTreeSet};

use parenox_frontend::reader::{Form, Kind};

use crate::{Config, strip_first};

#[derive(Default)]
pub(super) struct MacroImports<'a> {
    loaded: BTreeSet<&'a str>,
    aliases: BTreeMap<&'a str, Option<(&'a str, bool)>>,
    rebound: BTreeSet<(&'a str, &'a str)>,
}

impl<'a> MacroImports<'a> {
    pub(super) fn from_clauses(
        declaration: &'a Form,
        clauses: &'a [Form],
        body_names: &BTreeSet<&'a str>,
        config: &Config,
    ) -> Option<Self> {
        // The JVM ns macro evaluates namespace metadata before its imports.
        let Kind::List(forms) = &declaration.kind else {
            return None;
        };
        let [head, name, tail @ ..] = forms.as_slice() else {
            return None;
        };
        if !matches!((&head.kind, &name.kind), (Kind::Symbol(_), Kind::Symbol(_)))
            || strip_first(tail, Form::is_string)
                .first()
                .is_some_and(|form| form.map().is_some())
        {
            return None;
        }
        let mut imports = Self::default();
        // single_namespace already validates the shapes of the clauses and options.
        for clause in clauses {
            let Kind::List(items) = &clause.without_metadata().kind else {
                return None;
            };
            let (head, specs) = items.split_first()?;
            match head.keyword()? {
                ":require" => {}
                ":use" | ":use-macros" | ":refer" | ":require-macros" => return None,
                _ => continue,
            }
            for spec in specs {
                if let Some(library) = spec.symbol() {
                    if config.macro_bodies.contains_key(library) {
                        imports.loaded.insert(library);
                    }
                    continue;
                }
                let (library, options) = spec.vector()?.split_first()?;
                let library = library.symbol()?;
                let (options, []) = options.as_chunks::<2>() else {
                    return None;
                };
                let mut alias = None;
                for [key, value] in options {
                    match key.keyword()? {
                        key @ (":as" | ":as-alias") => {
                            if alias.replace((value.symbol()?, key == ":as")).is_some() {
                                return None;
                            }
                        }
                        ":refer" | ":rename" | ":only" | ":exclude" => {}
                        _ => return None,
                    }
                }
                let modeled = config.macro_bodies.contains_key(library);
                if alias.is_none_or(|(_, loads)| loads) && modeled {
                    imports.loaded.insert(library);
                }
                if let Some((name, loads)) = alias {
                    // Track redirects too: an alias wins over a literal namespace qualifier.
                    imports
                        .aliases
                        .entry(name)
                        .and_modify(|previous| *previous = None)
                        .or_insert(modeled.then_some((library, loads)));
                }
            }
        }
        if !imports.loaded.is_empty() {
            for (prefix, name) in body_names
                .iter()
                .filter_map(|symbol| symbol.split_once('/'))
            {
                if let Some(namespace) = imports.namespace(prefix, false) {
                    imports.rebound.insert((namespace, name));
                }
                // A reference to the canonical spelling also makes alias calls opaque.
                if imports.loaded.contains(prefix) {
                    imports.rebound.insert((prefix, name));
                }
            }
        }
        Some(imports)
    }

    fn namespace(&self, prefix: &str, require_loaded_alias: bool) -> Option<&'a str> {
        match self.aliases.get(prefix) {
            // Alias-only declarations can name a Var for a possible rebinding,
            // but cannot prove a macro call is available.
            Some(alias) => alias.and_then(|(namespace, loads)| {
                (!require_loaded_alias || loads).then_some(namespace)
            }),
            None => self.loaded.get(prefix).copied(),
        }
    }

    pub(super) fn body_after(&self, spelling: &str, config: &Config) -> Option<usize> {
        if self.loaded.is_empty() {
            return None;
        }
        let (prefix, name) = spelling.split_once('/')?;
        let namespace = self.namespace(prefix, true)?;
        if self.rebound.contains(&(namespace, name)) {
            return None;
        }
        config.macro_bodies.get(namespace)?.get(name).copied()
    }
}
