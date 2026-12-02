//! Resolve explicit call models and statically imported JVM qualifiers.

use std::collections::{BTreeMap, BTreeSet};

use parenox_frontend::reader::{Form, Kind};

use crate::{Config, strip_first};

#[derive(Default)]
pub(super) struct CallImports<'a> {
    loaded: BTreeSet<&'a str>,
    aliases: BTreeMap<&'a str, Option<(&'a str, bool)>>,
    rebound: BTreeSet<(&'a str, &'a str)>,
    pub(super) functions_in_scope: bool,
}

impl<'a> CallImports<'a> {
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
        let track_external = config.has_function_calls();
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
                    if track_external || config.has_call_model_in(library) {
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
                let track = track_external || config.has_call_model_in(library);
                if alias.is_none_or(|(_, loads)| loads) && track {
                    imports.loaded.insert(library);
                }
                if let Some((name, loads)) = alias {
                    // Track redirects too: an alias wins over a literal namespace qualifier.
                    imports
                        .aliases
                        .entry(name)
                        .and_modify(|previous| *previous = None)
                        .or_insert(track.then_some((library, loads)));
                }
            }
        }
        if !imports.loaded.is_empty() {
            for (prefix, name) in body_names
                .iter()
                .filter_map(|symbol| symbol.split_once('/'))
            {
                if let Some(namespace) = imports.namespace(prefix, false)
                    && config.has_call_model_in(namespace)
                {
                    imports.rebound.insert((namespace, name));
                }
                // A reference to the canonical spelling also makes alias calls opaque.
                if imports.loaded.contains(prefix) && config.has_call_model_in(prefix) {
                    imports.rebound.insert((prefix, name));
                }
            }
        }
        imports.functions_in_scope = track_external
            && imports
                .loaded
                .iter()
                .any(|name| config.has_function_calls_in(name));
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

    pub(super) fn static_call<'head>(&self, spelling: &'head str) -> Option<(&'a str, &'head str)> {
        if self.loaded.is_empty() {
            return None;
        }
        let (prefix, name) = spelling.split_once('/')?;
        Some((self.namespace(prefix, true)?, name))
    }

    pub(super) fn body_after(
        &self,
        spelling: &str,
        config: &Config,
        legacy_functions: bool,
    ) -> Option<usize> {
        let (namespace, name) = self.static_call(spelling)?;
        if self.rebound.contains(&(namespace, name))
            || !legacy_functions && config.is_function_call(namespace, name)
        {
            return None;
        }
        config.call_body_start(namespace, name)
    }

    pub(super) fn external_redefs(&self, bindings: &[Form], config: &Config) -> bool {
        let (pairs, []) = bindings.as_chunks::<2>() else {
            return false;
        };
        let mut seen = BTreeSet::new();
        pairs.iter().all(|[target, _]| {
            let Some((prefix, name)) = target.symbol().and_then(|symbol| symbol.split_once('/'))
            else {
                return false;
            };
            let Some(namespace) = self.namespace(prefix, true) else {
                return false;
            };
            !matches!(namespace, "clojure.core" | "clojure.test")
                && config.call_body_start(namespace, name).is_none()
                && seen.insert((namespace, name))
        })
    }
}
