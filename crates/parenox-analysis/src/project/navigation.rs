//! Source queries over the current project snapshot.
mod archive;
mod call_hierarchy;
mod completion_docs;
mod completion_locals;
mod completion_require;
pub(super) use completion_require::declares_namespace;
mod declaration;
mod hover;
mod implementations;
mod java_completion;
mod namespace_move;
mod recovered_types;
mod rename;
mod semantic;
mod signatures;
mod specs;
mod test_tree;
mod usages;

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ops::Range;

pub use archive::ArchiveDeclarations;
pub use call_hierarchy::{CallHierarchyCalls, CallHierarchyItem};
pub use completion_docs::{SourceExport, namespace_exports};
pub use completion_locals::LocalCompletion;
use completion_require::LiteralRequireSite;
pub use hover::{
    BindingType, DocumentHover, LocalHover, SourceHover, VarDocumentation, namespace_documentation,
};
pub(super) use recovered_types::{CheckedPrefix, RecoveredDelimiters};
pub use semantic::{InspectedReference, SemanticSymbol, SemanticSymbolKind};
use serde::Serialize;
pub use signatures::{ArgumentKeyword, CallSignature, CallSignatures};
pub use test_tree::{SourceTestKind, SourceTestNode};

use crate::ContractOrigin;
use crate::checker::{Declarations, ProjectCall, ScopedReference, java_type_tag_at};
use crate::reader::{Form, Kind, Span};

use super::{FileCache, Session, Source, TypeQueries};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Definition {
    pub path: String,
    pub span: Span,
}

pub struct PrivacyDeclaration<'a> {
    pub operator: &'a Form,
    pub name: &'a Form,
    pub attribute: Option<&'a Form>,
    pub core_name: &'static str,
}

#[derive(Serialize)]
pub struct VarInfo {
    pub name: String,
    pub signatures: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contract: Option<ContractOrigin>,
}

struct ResolvedVar<'a> {
    namespace: &'a str,
    name: &'a str,
    path: &'a str,
    source: &'a FileCache,
    span: Span,
}

type Provider<'a> = (&'a str, &'a FileCache, &'a Declarations, &'a [Form]);

impl ResolvedVar<'_> {
    fn definition(&self) -> Definition {
        Definition {
            path: self.path.into(),
            span: self.span,
        }
    }

    fn info(&self) -> VarInfo {
        let name = format!("{}/{}", self.namespace, self.name);
        let contract = self
            .source
            .model
            .as_ref()
            .and_then(|model| model.functions.get(&name))
            .and_then(|function| function.contract.as_ref());
        VarInfo {
            name,
            signatures: contract.map_or_else(Vec::new, |contract| {
                contract
                    .signatures
                    .iter()
                    .map(ToString::to_string)
                    .collect()
            }),
            contract: contract.map(|contract| contract.origin.as_ref().clone()),
        }
    }
}

enum SourceTarget<'a> {
    Local(Span),
    Var(ResolvedVar<'a>),
}

impl Session {
    /// Returns the selected top-level source form containing the whole span.
    pub fn containing_source_form(&self, path: &str, span: Span) -> Option<Span> {
        let forms = &self.current_file(path)?.forms;
        let index = forms.partition_point(|form| form.span.end.offset <= span.start.offset);
        let source = forms.get(index)?.span;
        (source.start.offset <= span.start.offset && span.end.offset <= source.end.offset)
            .then_some(source)
    }

    /// Find an active source contract in the provider's current snapshot.
    pub fn source_contract_declaration(
        &self,
        origin: &ContractOrigin,
    ) -> Option<(Source<'_>, Span)> {
        let (path, file) = self.files.get_key_value(origin.path.as_deref()?)?;
        if file.snapshot != self.snapshot {
            return None;
        }
        let model = file.model.as_ref()?;
        let span = if matches!(
            origin.kind,
            crate::ContractKind::RecordFactory | crate::ContractKind::SourceArity
        ) {
            let (_, name) = origin.name.split_once('/')?;
            let active = if origin.kind == crate::ContractKind::SourceArity {
                model.has_source_arity_origin(origin)
            } else {
                model.has_record_factory_origin(origin)
            };
            if !active {
                return None;
            }
            file.declarations
                .as_ref()?
                .source_var(&file.forms, name, false)?
        } else {
            model.source_contract_span(origin)?
        };
        Some((
            Source {
                path,
                source: &file.source,
            },
            span,
        ))
    }

    /// Resolves a source var, local binding, namespace or named spec at a UTF-8 byte offset.
    /// Ambiguous declarations and references outside successfully read forms have no target.
    pub fn definition(&self, path: &str, offset: usize) -> Option<Definition> {
        if let Some(spec) = self.spec_definition(path, offset) {
            return Some(spec);
        }
        if let Some((namespace, name)) = self.literal_require_var_at(path, offset) {
            return Some(
                self.resolve_source_var(path, namespace, name, None)?
                    .definition(),
            );
        }
        Some(match self.source_target(path, offset) {
            Some(SourceTarget::Var(target)) => target.definition(),
            Some(SourceTarget::Local(span)) => Definition {
                path: path.into(),
                span,
            },
            None => {
                let namespace = self.namespace_reference_at(path, offset)?;
                let (path, _, provider, forms) = self.navigation_provider(namespace)?;
                Definition {
                    path: path.into(),
                    span: provider.namespace_selection(forms)?,
                }
            }
        })
    }

    /// Describes a qualified source var and any signature from the checked declaration model.
    pub fn var_at(&self, path: &str, offset: usize) -> Option<VarInfo> {
        let SourceTarget::Var(target) = self.source_target(path, offset)? else {
            return None;
        };
        Some(target.info())
    }

    /// Find a safe qualified spelling for a checked class-resolution diagnostic.
    pub fn dotted_var_fix(
        &self,
        path: &str,
        range: Range<usize>,
        message: &str,
    ) -> Option<Cow<'_, str>> {
        let file = self.current_file(path)?;
        let (_, forms) = file.navigation_source()?;
        let site = symbol_form_at(forms, range.start)?;
        if (site.span.start.offset..site.span.end.offset) != range {
            return None;
        }
        // A class object can be a valid value. Only offer the edit when the
        // checker visited this occurrence as a call or a prepared callback.
        if !file
            .functions
            .values()
            .any(|function| function.result.dotted_callable_sites.contains(&site.span))
        {
            return None;
        }
        file.model.as_ref()?.dotted_var_fix(
            site.symbol()?,
            self.query_globals.as_ref()?,
            range.start,
            message,
        )
    }

    pub fn complete_qualified_var(&self, path: &str, prefix: &str, limit: usize) -> Vec<String> {
        self.complete_qualified_var_at(path, prefix, 0, limit)
    }

    /// Complete a qualified var in the caller's (possibly incomplete) buffer.
    pub fn complete_qualified_var_at(
        &self,
        path: &str,
        prefix: &str,
        offset: usize,
        limit: usize,
    ) -> Vec<String> {
        let Some((qualifier, prefix)) = prefix.split_once('/').filter(|(ns, _)| !ns.is_empty())
        else {
            return Vec::new();
        };
        let Some(namespace) = self.completion_namespace_at(path, qualifier, offset) else {
            return Vec::new();
        };
        let Some((provider_path, _, provider, forms)) = self.navigation_provider(namespace) else {
            return Vec::new();
        };
        provider
            .top_level_names(forms)
            .into_iter()
            .filter(|name| {
                name.starts_with(prefix)
                    && provider
                        .source_var(forms, name, provider_path != path)
                        .is_some()
            })
            .take(limit)
            .map(|name| format!("{qualifier}/{name}"))
            .collect()
    }

    /// Complete named specs registered in this project, preserving the alias
    /// or auto-resolution prefix used by the caller.
    pub fn complete_spec_key(&self, path: &str, prefix: &str, limit: usize) -> Vec<String> {
        let Some((caller, _)) = self
            .current_file(path)
            .and_then(FileCache::navigation_source)
        else {
            return Vec::new();
        };
        let (search, qualified) = if let Some(auto) = prefix.strip_prefix("::") {
            let (namespace, local) = auto
                .split_once('/')
                .map_or((caller.namespace(), auto), |(alias, local)| {
                    (caller.qualifier(alias), local)
                });
            (format!(":{namespace}/{local}"), true)
        } else {
            (prefix.to_owned(), false)
        };
        self.specs
            .types
            .range(search.clone()..)
            .map_while(|(key, _)| key.strip_prefix(&search).map(|suffix| (key, suffix)))
            .take(limit)
            .map(|(key, suffix)| {
                if qualified {
                    format!("{prefix}{suffix}")
                } else {
                    key.clone()
                }
            })
            .collect()
    }

    pub fn core_completion_visible(&self, path: &str, name: &str, offset: usize) -> bool {
        self.current_file(path)
            .and_then(FileCache::navigation_source)
            .is_none_or(|(decl, forms)| decl.core_completion_visible(forms, name, offset))
    }

    /// Identify a reference to the standard get or get-in functions in evaluated source.
    pub fn core_lookup_at(&self, path: &str, offset: usize) -> Option<&str> {
        if self.has_source_namespace("clojure.core") {
            return None;
        }
        let file = self.current_file(path)?;
        let (declarations, forms) = file.navigation_source()?;
        let (spelling, reference) = declarations.evaluated_reference_at(
            forms,
            offset,
            self.has_standard_test(),
            |namespace, name, arity| self.navigation_call(namespace, name, arity),
        )?;
        let (namespace, name) = if let Some((qualifier, name)) = spelling.split_once('/') {
            (self.completion_namespace_at(path, qualifier, offset)?, name)
        } else if let Some(target) = self.literal_require_referred_var(path, offset) {
            target
        } else {
            match reference {
                ScopedReference::Referred(namespace, name) => (namespace, name),
                ScopedReference::InNamespace(name)
                    if declarations.hover_core_visible(forms, name, offset) =>
                {
                    ("clojure.core", name)
                }
                _ => return None,
            }
        };
        (namespace == "clojure.core" && matches!(name, "get" | "get-in")).then_some(name)
    }

    /// Check whether a refactor can introduce an unqualified core name in this file.
    /// The caller also checks lexical binders in the enclosing syntax.
    pub fn refactor_core_visible(&self, path: &str, name: &str, offset: usize) -> bool {
        !self.has_source_namespace("clojure.core")
            && self
                .current_file(path)
                .and_then(FileCache::navigation_source)
                .is_some_and(|(declarations, forms)| {
                    !declarations.has_top_level_require
                        && declarations.hover_core_visible(forms, name, offset)
                })
    }

    /// Look up a local name at the start of an expression whose evaluation is known.
    pub fn refactor_local_binding_at(&self, path: &str, name: &str, offset: usize) -> Option<bool> {
        let (declarations, forms) = self.current_file(path)?.navigation_source()?;
        declarations.lexical_binding_at(
            forms,
            offset,
            name,
            self.has_standard_test(),
            |namespace, name, arity| self.navigation_call(namespace, name, arity),
        )
    }

    pub fn privacy_declaration_at(
        &self,
        path: &str,
        offset: usize,
    ) -> Option<PrivacyDeclaration<'_>> {
        let (declarations, forms) = self.current_file(path)?.navigation_source()?;
        let form = forms
            .iter()
            .find(|form| form.span.start.offset <= offset && offset < form.span.end.offset)?;
        let Kind::List(items) = &form.without_metadata().kind else {
            return None;
        };
        let [operator, name, tail @ ..] = items.as_slice() else {
            return None;
        };
        if name.symbol()?.contains('/') {
            return None;
        }
        let core_name = declarations.privacy_operator(forms, operator)?;
        let attribute = if matches!(core_name, "defn" | "defn-") {
            Declarations::function_privacy_attribute(tail)
        } else {
            None
        };
        Some(PrivacyDeclaration {
            operator,
            name,
            attribute,
            core_name,
        })
    }

    fn current_file(&self, path: &str) -> Option<&FileCache> {
        self.files
            .get(path)
            .filter(|file| file.snapshot == self.snapshot)
    }

    fn namespace_reference_at(&self, path: &str, offset: usize) -> Option<&str> {
        let file = self.current_file(path)?;
        if !file.source.is_char_boundary(offset) {
            return None;
        }
        let declarations = file.navigation_declarations()?;
        declarations.namespace_reference_at(offset).or_else(|| {
            let LiteralRequireSite::Namespace(namespace) =
                self.literal_require_site(path, offset)?
            else {
                return None;
            };
            Some(namespace)
        })
    }

    fn literal_require_var_at(&self, path: &str, offset: usize) -> Option<(&str, &str)> {
        let declarations = self.current_file(path)?.navigation_declarations()?;
        if !declarations.has_top_level_require {
            return None;
        }
        if let Some(LiteralRequireSite::Var(namespace, name)) =
            self.literal_require_site(path, offset)
        {
            return Some((namespace, name));
        }
        self.literal_require_qualified_var(path, offset)
            .or_else(|| self.literal_require_referred_var(path, offset))
    }

    fn source_target(&self, path: &str, offset: usize) -> Option<SourceTarget<'_>> {
        let file = self.current_file(path)?;
        if !file.source.is_char_boundary(offset) {
            return None;
        }
        let (declarations, forms) = file.navigation_source()?;
        self.source_target_in(path, offset, declarations, forms)
    }

    fn source_target_in<'a>(
        &'a self,
        path: &str,
        offset: usize,
        declarations: &'a Declarations,
        forms: &'a [Form],
    ) -> Option<SourceTarget<'a>> {
        let qualified = declarations
            .referral_at(offset)
            .or_else(|| declarations.qualified_reference(symbol_at(forms, offset)?));
        let (namespace, local, before) = match qualified {
            Some((namespace, local)) => (namespace, local, None),
            None => match declarations.scoped_reference_at(
                forms,
                offset,
                self.has_standard_test(),
                |namespace, local, actual| self.navigation_call(namespace, local, actual),
            )? {
                ScopedReference::Referred(namespace, local) => (namespace, local, None),
                ScopedReference::InNamespace(local) => {
                    (declarations.namespace(), local, Some(offset))
                }
                ScopedReference::Local(span) => return Some(SourceTarget::Local(span)),
            },
        };
        self.resolve_source_var(path, namespace, local, before)
            .map(SourceTarget::Var)
    }

    fn resolve_source_var<'a>(
        &'a self,
        path: &str,
        namespace: &'a str,
        local: &'a str,
        before: Option<usize>,
    ) -> Option<ResolvedVar<'a>> {
        let (target_path, candidate, provider, forms) = self.navigation_provider(namespace)?;
        let span = if let Some(offset) = before {
            provider.source_var_before(forms, local, offset)
        } else {
            provider.source_var(forms, local, target_path != path)
        }?;
        Some(ResolvedVar {
            namespace,
            name: local,
            path: target_path,
            source: candidate,
            span,
        })
    }

    fn has_standard_test(&self) -> bool {
        !self.has_source_namespace("clojure.test")
    }

    pub(super) fn has_source_namespace(&self, namespace: &str) -> bool {
        self.navigation_namespaces().contains_key(namespace)
    }

    fn navigation_namespaces(&self) -> &BTreeMap<Box<str>, Option<Box<str>>> {
        self.navigation_namespaces.get_or_init(|| {
            let mut namespaces = BTreeMap::new();
            for (path, file) in &self.files {
                if file.snapshot == self.snapshot
                    && let Some(declarations) = file.navigation_declarations()
                {
                    namespaces
                        .entry(declarations.namespace().into())
                        .and_modify(|provider| *provider = None)
                        .or_insert_with(|| Some(path.as_str().into()));
                }
            }
            namespaces
        })
    }

    fn navigation_call(&self, namespace: &str, local: &str, actual: usize) -> ProjectCall {
        self.resolve_navigation_call(namespace, local, actual, false)
    }

    fn resolve_navigation_call(
        &self,
        namespace: &str,
        local: &str,
        actual: usize,
        lexical: bool,
    ) -> ProjectCall {
        let Some((_, file, declarations, forms)) = self.navigation_provider(namespace) else {
            return ProjectCall::Unknown;
        };
        if file.parse_error.is_some() {
            return ProjectCall::Unknown;
        }
        let globals = self.query_globals.as_deref();
        if *file
            .known_var_surface
            .get_or_init(|| declarations.has_known_var_surface(forms))
        {
            return declarations
                .project_call(forms, local, actual)
                .with_source_proof(globals, namespace, local);
        }
        if lexical
            && *file
                .static_macro_surface
                .get_or_init(|| declarations.has_static_macro_surface(forms))
            && !self.has_source_namespace("clojure.core")
            && globals.is_some_and(|globals| {
                !globals.has_root_write(namespace, local)
                    && ["defmacro", "defn", "defn-"]
                        .iter()
                        .all(|name| !globals.has_root_write("clojure.core", name))
            })
            && matches!(
                declarations.project_call(forms, local, actual),
                ProjectCall::Function { .. }
            )
        {
            // Lexical queries only need to know that the arguments are evaluated.
            return ProjectCall::function(None);
        }
        ProjectCall::Unknown
    }

    fn navigation_provider(&self, namespace: &str) -> Option<Provider<'_>> {
        let path = self.navigation_namespaces().get(namespace)?.as_deref()?;
        let candidate = self.current_file(path)?;
        let (declarations, forms) = candidate.navigation_source()?;
        Some((path, candidate, declarations, forms))
    }
}

fn symbol_at(forms: &[Form], offset: usize) -> Option<&str> {
    symbol_form_at(forms, offset)?.symbol()
}

fn symbol_form_at(forms: &[Form], offset: usize) -> Option<&Form> {
    source_symbol_form_at(forms, offset, SymbolSite::Source)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SymbolSite {
    Source,
    TypeHint,
    Hover,
}

fn source_symbol_form_at(forms: &[Form], offset: usize, site: SymbolSite) -> Option<&Form> {
    let index = forms.partition_point(|form| form.span.end.offset <= offset);
    let form = forms.get(index)?;
    if site == SymbolSite::TypeHint
        && let Some(tag) = java_type_tag_at(form, offset)
    {
        return Some(tag);
    }
    let bare = form.without_metadata();
    if site == SymbolSite::Hover
        && offset < bare.span.start.offset
        && matches!(
            &bare.kind,
            Kind::Vector(_) | Kind::List(_) | Kind::AnonymousFunction(_)
        )
    {
        // Find the written occurrence. The type query decides which metadata
        // was evaluated after wrapper merging and reachability checks.
        let mut wrapper = form;
        while let Kind::Metadata(metadata, target) = &wrapper.kind {
            if (metadata.span.start.offset..metadata.span.end.offset).contains(&offset) {
                let Kind::Map(items) = &metadata.without_metadata().kind else {
                    return None;
                };
                // The reader gives a shorthand tag and its synthetic key the
                // same span. Search values to retain the tag at that position.
                let pairs = items.as_chunks::<2>().0;
                let index = pairs.partition_point(|[_, value]| value.span.end.offset <= offset);
                let [_, value] = pairs.get(index)?;
                return source_symbol_form_at(std::slice::from_ref(value), offset, site);
            }
            wrapper = target;
        }
    }
    if offset < bare.span.start.offset || offset >= bare.span.end.offset {
        return None;
    }
    match &bare.kind {
        Kind::Symbol(_) | Kind::AnonymousArgument(_) if site != SymbolSite::TypeHint => Some(bare),
        Kind::List(items)
            if !matches!(
                items.first().and_then(Form::symbol),
                Some("ns" | "clojure.core/ns" | "quote")
            ) =>
        {
            source_symbol_form_at(items, offset, site)
        }
        Kind::Vector(items)
        | Kind::Map(items)
        | Kind::Set(items)
        | Kind::AutoNamespacedMap { entries: items, .. } => {
            source_symbol_form_at(items, offset, site)
        }
        Kind::AnonymousFunction(function) => source_symbol_form_at(&function.body, offset, site),
        _ => None,
    }
}

const MAX_CACHED_TYPE_QUERIES: usize = 128;

fn cached_type_query<T: Clone, K: Copy + Ord>(
    cache: &TypeQueries<T, K>,
    key: K,
    infer: impl FnOnce() -> Option<T>,
) -> Option<T> {
    let entries = cache.get_or_init(Default::default);
    if let Some(value) = entries.lock().unwrap().get(&key).cloned() {
        return value;
    }
    let value = infer();
    let mut entries = entries.lock().unwrap();
    if let Some(current) = entries.get(&key) {
        return current.clone();
    }
    if entries.len() == MAX_CACHED_TYPE_QUERIES {
        entries.pop_first();
    }
    entries.insert(key, value.clone());
    value
}

#[cfg(test)]
mod cache_tests {
    use super::{MAX_CACHED_TYPE_QUERIES, TypeQueries, cached_type_query};

    #[test]
    fn type_query_cache_reuses_results_and_bounds_distinct_sites() {
        let mut cache = TypeQueries::default();
        assert_eq!(
            cached_type_query(&cache, 0, || Some("found")),
            Some("found")
        );
        assert_eq!(cached_type_query(&cache, 1, || None), None);
        assert_eq!(
            cached_type_query(&cache, 0, || panic!("cached result")),
            Some("found")
        );
        assert_eq!(cached_type_query(&cache, 1, || panic!("cached miss")), None);
        for offset in 2..MAX_CACHED_TYPE_QUERIES + 10 {
            cached_type_query(&cache, offset, || Some("other result"));
        }
        assert_eq!(
            cache.get().unwrap().lock().unwrap().len(),
            MAX_CACHED_TYPE_QUERIES
        );
        cache.take();
        assert_eq!(
            cached_type_query(&cache, 0, || Some("updated")),
            Some("updated")
        );
    }
}
