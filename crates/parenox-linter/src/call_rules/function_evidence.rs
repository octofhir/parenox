//! Narrow JVM declaration evidence, from caller-supplied source text only.

use std::collections::{BTreeMap, BTreeSet};

use parenox_frontend::reader::{self, Conditionals, Form, Kind};

use super::local_functions::{MAX_POSITIONAL_ARITY, simple_symbol};
use super::{
    CORE, core_exclusions, inert_body_metadata, inert_namespace_prelude, namespace_sensitive_value,
    reflection_flag, strip_first,
};
use crate::namespace_declaration::{leading_namespace, single_namespace};
use crate::{Config, Language};

/// Opt-in arities for configured external functions with matching declarations.
///
/// This is source evidence, not a loaded Var or a proof about runtime mutations
/// and arbitrary macro effects. Supply the actual sources used by the JVM.
#[derive(Debug, Default)]
pub struct JvmFunctionEvidence {
    namespaces: BTreeMap<String, BTreeMap<String, usize>>,
}

impl JvmFunctionEvidence {
    /// Inspect only the supplied texts and only the JVM branch of .cljc files.
    /// No project discovery, macro expansion, evaluation, or I/O is performed.
    /// Duplicate or unsupported providers do not supply evidence.
    pub fn from_sources(sources: &[(&str, Language)], config: &Config) -> Self {
        let mut result = Self::default();
        if !config.has_function_calls() {
            return result;
        }
        let mut seen = BTreeSet::new();
        for &(source, language) in sources {
            let mode = match language {
                Language::Clojure => Conditionals::Reject,
                Language::Cljc => Conditionals::Select(":clj"),
                Language::ClojureScript => continue,
            };
            let (forms, error) = reader::read_prefix(source, mode);
            let Some((namespace, clauses, body)) = leading_namespace(&forms) else {
                // An unidentified input may be another version of a provider.
                return Self::default();
            };
            if !seen.insert(namespace.to_owned()) {
                result.namespaces.remove(namespace);
            } else if config.has_function_calls_in(namespace)
                && error.is_none()
                && single_namespace(&forms) == Some(namespace)
                && static_namespace(&forms[0], clauses)
                && let Some(entries) =
                    provider_functions(&forms[0], clauses, body, namespace, config)
                && !entries.is_empty()
            {
                result.namespaces.insert(namespace.to_owned(), entries);
            }
        }
        result
    }

    /// The fixed JVM arity of a witnessed, fully qualified function.
    pub fn arity(&self, qualified: &str) -> Option<usize> {
        let (namespace, name) = qualified.split_once('/')?;
        self.arity_in(namespace, name)
    }

    pub(super) fn arity_in(&self, namespace: &str, name: &str) -> Option<usize> {
        self.namespaces.get(namespace)?.get(name).copied()
    }

    pub(super) fn contains_namespace(&self, namespace: &str) -> bool {
        self.namespaces.contains_key(namespace)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.namespaces.is_empty()
    }
}

pub(super) fn static_namespace(declaration: &Form, clauses: &[Form]) -> bool {
    if !inert_namespace_prelude(declaration) || !inspectable(declaration) {
        return false;
    }
    let exclusions = core_exclusions(declaration, clauses);
    let mut aliases = BTreeSet::new();
    clauses.iter().all(|clause| {
        if exclusions
            .as_ref()
            .is_some_and(|exclusions| std::ptr::eq(exclusions.clause, clause))
        {
            return true;
        }
        let Kind::List(items) = &clause.without_metadata().kind else {
            return false;
        };
        let [head, specs @ ..] = items.as_slice() else {
            return false;
        };
        head.keyword() == Some(":require")
            && specs.iter().all(|spec| {
                if spec.symbol().is_some() {
                    return true;
                }
                let Some((lib, options)) = spec.vector().and_then(<[_]>::split_first) else {
                    return false;
                };
                lib.symbol().is_some()
                    && match options {
                        [] => true,
                        [key, alias] if matches!(key.keyword(), Some(":as" | ":as-alias")) => alias
                            .symbol()
                            .is_some_and(|alias| alias != "clojure.core" && aliases.insert(alias)),
                        // A refer/rename may replace the core declaration macros.
                        _ => false,
                    }
            })
    })
}

pub(super) fn inspectable(form: &Form) -> bool {
    inspect(form, Boundary::Consumer)
}

pub(super) fn inspectable_core_calls(form: &Form) -> bool {
    inspect(form, Boundary::CoreCalls)
}

pub(super) fn inspectable_protocol_body(form: &Form) -> bool {
    inspect(form, Boundary::ProtocolBody)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Boundary {
    Consumer,
    Provider,
    CoreCalls,
    ProtocolBody,
}

fn inspect(form: &Form, boundary: Boundary) -> bool {
    let nested = |form: &Form| inspect(form, boundary);
    match &form.kind {
        Kind::Symbol(name) => {
            let (qualifier, member) = name.split_once('/').unwrap_or(("", name));
            !(matches!(boundary, Boundary::CoreCalls | Boundary::ProtocolBody) && namespace_interop(qualifier, member))
                && !matches!(name.as_str(), "Var" | "clojure.lang.Var")
                && !matches!(qualifier, "Var" | "clojure.lang.Var")
                && !matches!(
                    member.trim_start_matches('.'),
                    "setMacro" | "setMeta" | "resetMeta" | "bindRoot" | "unbindRoot" | "alterRoot"
                )
                // CoreCalls has separately excluded a redirected clojure.core
                // qualifier. A call such as library/eval is not a stock mutator.
                && !((boundary != Boundary::CoreCalls || matches!(qualifier, "" | "clojure.core"))
                    && namespace_sensitive_value(name))
                && !matches!(
                    member,
                    "var"
                        | "find-var"
                        | "resolve"
                        | "ns-resolve"
                        | "requiring-resolve"
                        | "find-ns"
                        | "alter-meta!"
                        | "reset-meta!"
                        | "import"
                )
                && !(boundary == Boundary::ProtocolBody && matches!(member,
                    "defprotocol" | "definterface" | "defrecord" | "deftype" | "declare"))
                && !(matches!(boundary, Boundary::Provider | Boundary::ProtocolBody)
                    && matches!(
                        member,
                        "def" | "defn" | "defn-" | "defmacro" | "set!" | "with-redefs"
                    ))
        }
        Kind::Metadata(meta, form) => inert_body_metadata(meta) && nested(form),
        Kind::Tagged(_, _) | Kind::Conditional { .. } => false,
        Kind::List(forms) if boundary == Boundary::CoreCalls => {
            inert_declaration_attributes(forms) && forms.iter().all(nested)
        }
        Kind::List(forms)
        | Kind::Vector(forms)
        | Kind::Map(forms)
        | Kind::Set(forms)
        | Kind::AutoNamespacedMap { entries: forms, .. } => forms.iter().all(nested),
        Kind::AnonymousFunction(f) => f.body.iter().all(nested),
        Kind::Quote(form) | Kind::SyntaxQuote(form) | Kind::Unquote { form, .. } => nested(form),
        _ => true,
    }
}

fn namespace_interop(qualifier: &str, member: &str) -> bool {
    let namespace_class = |name| matches!(name, "Namespace" | "clojure.lang.Namespace");
    namespace_class(qualifier)
        || namespace_class(member.trim_end_matches('.'))
        || matches!(
            member.trim_start_matches('.'),
            "refer"
                | "unmap"
                | "intern"
                | "importClass"
                | "addAlias"
                | "removeAlias"
                | "findOrCreate"
        )
}

fn inert_declaration_attributes(forms: &[Form]) -> bool {
    let [head, _, tail @ ..] = forms else {
        return true;
    };
    if !matches!(
        head.symbol()
            .map(|name| name.strip_prefix(CORE).unwrap_or(name)),
        Some("defn" | "defn-" | "defmacro")
    ) {
        return true;
    }
    let tail = strip_first(tail, Form::is_string);
    let body = if let [attribute, rest @ ..] = tail
        && attribute.map().is_some()
    {
        if !inert_body_metadata(attribute) {
            return false;
        }
        rest
    } else {
        tail
    };
    // Only multi-arity declarations may end in an attribute map. A map at
    // the end of a single-arity body is an ordinary computed result.
    !matches!(
        body.first().map(|form| &form.without_metadata().kind),
        Some(Kind::List(_))
    ) || body
        .last()
        .is_none_or(|form| form.map().is_none() || inert_body_metadata(form))
}

fn provider_functions(
    declaration: &Form,
    clauses: &[Form],
    forms: &[Form],
    namespace: &str,
    config: &Config,
) -> Option<BTreeMap<String, usize>> {
    let exclusions = core_exclusions(declaration, clauses);
    let mut bound = BTreeSet::new();
    let mut result = BTreeMap::new();
    for form in forms {
        if reflection_flag(form) {
            continue;
        }
        // Unknown top-level code may install/rebind any Var, or alter imports.
        let Kind::List(items) = &form.kind else {
            return None;
        };
        let [head, target, signature @ ..] = items.as_slice() else {
            return None;
        };
        let Kind::Symbol(spelling) = &head.kind else {
            return None;
        };
        let core_head = spelling.strip_prefix(CORE).or_else(|| {
            exclusions
                .as_ref()
                .is_none_or(|exclusions| !exclusions.names.contains(spelling.as_str()))
                .then_some(spelling.as_str())
        })?;
        if !matches!(core_head, "defn" | "defn-" | "defmacro")
            || !items[1..]
                .iter()
                .all(|form| inspect(form, Boundary::Provider))
        {
            return None;
        }
        let binder = simple_symbol(target.without_metadata())?;
        // Do not assume later bare definition heads still resolve to stock macros.
        if matches!(binder, "defn" | "defn-" | "defmacro") || !bound.insert(binder) {
            return None;
        }
        let signature = strip_first(signature, Form::is_string);
        let arities = if let [attribute, rest @ ..] = signature
            && attribute.map().is_some()
        {
            if !inert_body_metadata(attribute) {
                return None;
            }
            rest
        } else {
            signature
        };
        if !declaration_arities(arities) {
            return None;
        }
        if core_head == "defn"
            && config.is_function_call(namespace, binder)
            && matches!(target.kind, Kind::Symbol(_))
            && let [params, _body @ ..] = signature
            && let Kind::Vector(args) = &params.kind
            && args.len() <= MAX_POSITIONAL_ARITY
        {
            let mut seen = BTreeSet::new();
            if args
                .iter()
                .all(|arg| simple_symbol(arg).is_some_and(|arg| seen.insert(arg)))
            {
                result.insert(binder.to_owned(), args.len());
            }
        }
    }
    Some(result)
}

pub(super) fn declaration_arities(forms: &[Form]) -> bool {
    if let [args, _, ..] = forms
        && args.vector().is_some()
    {
        return parameter_shape(args).is_some();
    }
    let mut fixed = BTreeSet::new();
    let mut variadic = None;
    for arity in forms {
        let Kind::List(clause) = &arity.kind else {
            return false;
        };
        let [params, _, ..] = clause.as_slice() else {
            return false;
        };
        match parameter_shape(params) {
            Some((count, false)) if fixed.insert(count) => {}
            Some((count, true)) if variadic.is_none() => variadic = Some(count),
            _ => return false,
        }
    }
    !forms.is_empty() && variadic.is_none_or(|count| fixed.last().is_none_or(|&n| n <= count))
}

fn parameter_shape(form: &Form) -> Option<(usize, bool)> {
    let params = form.vector()?;
    let fixed = params
        .iter()
        .position(|param| param.symbol() == Some("&"))
        .unwrap_or(params.len());
    let mut names = BTreeSet::new();
    if fixed > MAX_POSITIONAL_ARITY
        || !params[..fixed]
            .iter()
            .all(|param| simple_symbol(param.without_metadata()).is_some_and(|p| names.insert(p)))
    {
        return None;
    }
    let variadic = match &params[fixed..] {
        [] => false,
        [marker, rest]
            if matches!(marker.kind, Kind::Symbol(_))
                && simple_symbol(rest.without_metadata()).is_some_and(|p| names.insert(p)) =>
        {
            true
        }
        _ => return None,
    };
    Some((fixed, variadic))
}
