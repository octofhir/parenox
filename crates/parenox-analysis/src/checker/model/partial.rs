//! Definite call-site findings in function bodies without a checked signature.
mod source_edits;

use super::contracts::function_parts;
use super::declarations::symbols_match;
use super::externs::ExternalDeclaration;
use super::multimethods::method_scope;
use super::source_exports::{BodyInputChanges, SourceReads};
use super::{Declarations, DeclaredValue, Globals, Model};
use crate::checker::calls::{CORE_FORMAT, is_modeled_string_member};
use crate::checker::{
    Checker, Env, Value,
    function_forms::{Clause, function_clauses, split_method_name},
};
use crate::reader::{Form, Kind};
use crate::types::{Arity, Signature, Type};
use crate::{ContractKind, ContractOrigin, Diagnostic};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::sync::Arc;

use source_edits::BodySource;

const STRING_OPERATORS: &[&str] = &[
    "upper-case",
    "lower-case",
    "capitalize",
    "trim",
    "blank?",
    "join",
    "replace",
    "split",
];
const INDEX_OPERATORS: &[&str] = &["nth", "subvec"];
const CORE_METHOD_OPERATORS: &[&str] = &[
    "key",
    "keyword",
    "name",
    "namespace",
    "val",
    "subs",
    "symbol",
    "parse-long",
    "parse-double",
    "parse-boolean",
    "parse-uuid",
    "reset!",
];

struct CheckedBody {
    diagnostics: Box<[Diagnostic]>,
    published_sources: Arc<SourceReads>,
    local_helpers: Box<[String]>,
}

/// Cached body results indexed by their source positions in report order.
pub(crate) struct UnannotatedBodies {
    source: BodySource,
    bodies: BTreeMap<(bool, usize), CheckedBody>,
    wildcard_sources: SourceReads,
    published_sources: SourceReads,
    method_gap: Option<Diagnostic>,
    needs_check: bool,
}

impl UnannotatedBodies {
    fn new(
        declarations: &Declarations,
        model: &Model,
        globals: &mut Globals,
        source: &Arc<str>,
    ) -> Self {
        // A new public Var can change an unqualified name's resolution in
        // this file even when a previous body check did not read that Var.
        let ((), wildcard_sources) = globals.record_source_reads(|globals| {
            for namespace in &declarations.all_refers {
                globals.exports.get(namespace);
            }
        });
        Self {
            source: BodySource::new(model, source),
            bodies: BTreeMap::new(),
            wildcard_sources,
            published_sources: SourceReads::default(),
            method_gap: None,
            needs_check: true,
        }
    }

    pub(crate) fn retain_after_edit(&mut self, model: &Model, source: &Arc<str>) -> bool {
        if !self
            .source
            .retain_after_edit(model, source, &mut self.bodies)
        {
            return false;
        }
        self.method_gap = None;
        self.needs_check = true;
        true
    }

    pub(crate) fn invalidate(&mut self, changes: &BodyInputChanges) {
        let count = self.bodies.len();
        if changes.invalidates(&self.wildcard_sources) {
            self.bodies.clear();
        } else if changes.invalidates(&self.published_sources) {
            self.bodies
                .retain(|_, body| !changes.invalidates(&body.published_sources));
        }
        self.needs_check |= count != self.bodies.len();
    }

    pub(crate) fn covers(&self, offset: usize) -> bool {
        self.bodies.contains_key(&(false, offset)) || self.bodies.contains_key(&(true, offset))
    }

    pub(crate) fn len(&self) -> usize {
        self.bodies.len()
    }

    pub(crate) fn needs_check(&self) -> bool {
        self.needs_check
    }

    pub(crate) fn diagnostics(&self) -> impl Iterator<Item = &Diagnostic> {
        self.bodies
            .values()
            .flat_map(|body| body.diagnostics.iter())
            .chain(self.method_gap.iter())
    }

    pub(crate) fn refresh_cached(
        cached: &mut Option<Self>,
        declarations: &Declarations,
        forms: &[Form],
        model: &Model,
        globals: &mut Globals,
        source: &Arc<str>,
        checked_methods: &BTreeSet<usize>,
    ) -> usize {
        // Contracted method offsets come from this model's syntax and contracts.
        cached
            .get_or_insert_with(|| Self::new(declarations, model, globals, source))
            .refresh(declarations, forms, model, globals, source, checked_methods)
    }

    fn refresh(
        &mut self,
        declarations: &Declarations,
        forms: &[Form],
        model: &Model,
        globals: &mut Globals,
        source: &str,
        checked_methods: &BTreeSet<usize>,
    ) -> usize {
        if !self.needs_check {
            return 0;
        }
        let functions = declarations
            .unchecked_definitions(forms, model)
            .map(|form| (form.span.start.offset, form, false));
        let methods = declarations.method_forms.iter().filter_map(|&index| {
            let form = &forms[index];
            let Kind::List(items) = &form.without_metadata().kind else {
                return None;
            };
            let offset = items.first()?.span.start.offset;
            (!checked_methods.contains(&offset)).then_some((offset, form, true))
        });
        let mut rechecked = 0;
        let mut first_method = None;
        let mut method_count = 0;
        // Bodies often read the same few Vars. Share complete read sets
        // within a file and combine only distinct sets for invalidation.
        let mut reads: BTreeSet<_> = self
            .bodies
            .values()
            .map(|body| body.published_sources.clone())
            .collect();
        for (offset, form, method) in functions.chain(methods) {
            if let Entry::Vacant(entry) = self.bodies.entry((method, offset)) {
                let Some(clauses) = untyped_clauses(form, method) else {
                    continue;
                };
                let ((diagnostics, local_helpers), published_sources) = globals
                    .record_source_reads(|globals| {
                        check_unannotated_body(form, method, &clauses, model, globals, source)
                    });
                let published_sources =
                    reads.get(&published_sources).cloned().unwrap_or_else(|| {
                        let shared = Arc::new(published_sources);
                        reads.insert(shared.clone());
                        shared
                    });
                entry.insert(CheckedBody {
                    diagnostics,
                    published_sources,
                    local_helpers,
                });
                rechecked += 1;
            }
            if method && let Kind::List(items) = &form.without_metadata().kind {
                first_method.get_or_insert(items[0].span);
                method_count += 1;
            }
        }
        self.method_gap = first_method.map(|span| {
            let noun = if method_count == 1 {
                "method"
            } else {
                "methods"
            };
            Diagnostic::analysis_gap(
                "PNX9001",
                span,
                format!(
                    "Dispatch and parameter types are unchecked for {method_count} unannotated {noun} in this file"
                ),
            )
        });
        self.published_sources = SourceReads::default();
        for read_set in reads {
            self.published_sources.merge(&read_set);
        }
        self.needs_check = false;
        rechecked
    }
}

fn check_unannotated_body(
    form: &Form,
    method: bool,
    clauses: &BTreeMap<Arity, Clause<'_>>,
    model: &Model,
    globals: &Globals,
    source: &str,
) -> (Box<[Diagnostic]>, Box<[String]>) {
    let mut checker = Checker::new(model, globals, source);
    let env = if method {
        untyped_method_scope(form, clauses)
    } else {
        Env::new()
    };
    for clause in clauses.values() {
        checker.check_untyped_clause(clause, &env, true);
    }
    let helpers: BTreeSet<_> = checker
        .specializations
        .into_keys()
        .map(|(name, _, _)| name)
        .collect();
    let diagnostics = checker
        .diagnostics
        .into_iter()
        .filter(|diagnostic| {
            matches!(diagnostic.code.as_str(), "PNX2322" | "PNX2801")
                || (method && diagnostic.code == "PNX2554")
                || (diagnostic.code == "PNX2554"
                    && diagnostic.contract.as_ref().is_some_and(|origin| {
                        origin.kind == ContractKind::Builtin && origin.name == CORE_FORMAT
                    }))
                || retained_java_finding(diagnostic)
                || retained_body_coverage(diagnostic)
        })
        .collect();
    (diagnostics, helpers.into_iter().collect())
}

impl Declarations {
    pub(crate) fn check_untyped_calls(
        &self,
        forms: &[Form],
        model: &Model,
        globals: &Globals,
        source: &str,
    ) -> Vec<Diagnostic> {
        if !self.all_refers.is_empty() || !uses_standard_partial_calls(globals) {
            return Vec::new();
        }
        let extern_calls = globals.externs.as_ref().is_some_and(|externs| {
            std::iter::once(model.namespace())
                .chain(model.names.required_libraries.iter().map(String::as_str))
                .chain(
                    model
                        .names
                        .proven_alias_libraries
                        .iter()
                        .map(String::as_str),
                )
                .any(|namespace| {
                    externs.namespaces.get(namespace).is_some_and(|table| {
                        table
                            .values()
                            .any(|entry| matches!(entry, ExternalDeclaration::Function(_)))
                    })
                })
        });
        let mut definitions = self
            .unchecked_definitions(forms, model)
            .filter(|form| model.partial_check_candidate(form, globals, false, extern_calls))
            .peekable();
        let mut methods = self
            .method_forms
            .iter()
            .filter(|_| self.static_method_scope)
            .map(|&index| &forms[index])
            .filter(|form| model.partial_check_candidate(form, globals, true, false))
            .peekable();
        let functions = definitions.peek().is_some() && self.has_known_var_surface(forms);
        if !functions && methods.peek().is_none() {
            return Vec::new();
        }
        let shadowed = if self.static_method_scope {
            self.partial_shadowed(forms)
        } else {
            self.top_level_names(forms)
        };
        let definitions = definitions.filter(|_| functions);
        let mut diagnostics = Vec::new();
        for (form, method) in definitions
            .map(|form| (form, false))
            .chain(methods.map(|form| (form, true)))
        {
            let Some(clauses) = untyped_clauses(form, method) else {
                continue;
            };
            let mut checker = Checker::new(model, globals, source);
            checker.partial_scope = Some(Cow::Borrowed(&shadowed));
            checker.partial_method_body = method;
            let env = if method {
                untyped_method_scope(form, &clauses)
            } else {
                Env::new()
            };
            for clause in clauses.values() {
                checker.untyped_clause(clause, &env);
            }
            diagnostics.extend(checker.diagnostics.into_iter().filter(|diagnostic| {
                retained_body_coverage(diagnostic)
                    || diagnostic.contract.as_ref().is_some_and(|origin| {
                        if method {
                            let Some((namespace, local)) = origin.name.split_once('/') else {
                                return false;
                            };
                            return origin.kind == ContractKind::Builtin
                                && ((matches!(diagnostic.code.as_str(), "PNX2322" | "PNX2801")
                                    && method_operator(namespace, local))
                                    || (diagnostic.code == "PNX2801"
                                        && namespace == "clojure.core"
                                        && INDEX_OPERATORS.contains(&local)));
                        }
                        (matches!(diagnostic.code.as_str(), "PNX2322" | "PNX2801")
                            && partial_builtin_operator(&origin.name))
                            || (diagnostic.code == "PNX2801"
                                && origin.kind == ContractKind::Builtin
                                && origin
                                    .name
                                    .strip_prefix("clojure.core/")
                                    .is_some_and(|name| INDEX_OPERATORS.contains(&name)))
                            || (diagnostic.code == "PNX2322"
                                && origin.kind == ContractKind::Extern
                                && model.partial_extern_available(globals, origin, false))
                    })
            }));
        }
        diagnostics
    }

    pub(super) fn partial_shadowed<'a>(&'a self, forms: &'a [Form]) -> BTreeSet<&'a str> {
        let mut shadowed = self.top_level_names(forms);
        shadowed.extend(self.forward_vars.keys().map(String::as_str));
        shadowed
    }
}

pub(super) fn uses_standard_partial_calls(globals: &Globals) -> bool {
    ["clojure.core", "clojure.string"]
        .iter()
        .all(|namespace| !globals.project_namespaces.contains(*namespace))
}

pub(super) fn untyped_clauses(form: &Form, method: bool) -> Option<BTreeMap<Arity, Clause<'_>>> {
    let Kind::List(items) = &form.without_metadata().kind else {
        return None;
    };
    let body = if method {
        split_method_name(items.get(3..)?).1
    } else {
        function_parts(items.get(2..)?).0
    };
    function_clauses(body, form.span).ok()
}

pub(super) fn untyped_method_scope(form: &Form, clauses: &BTreeMap<Arity, Clause<'_>>) -> Env {
    let name = match &form.without_metadata().kind {
        Kind::List(items) => items.get(3..).and_then(|arms| split_method_name(arms).0),
        _ => None,
    };
    method_scope(name, || {
        Type::Function(
            clauses
                .keys()
                .map(|arity| Signature {
                    args: vec![Type::Any; arity.required()],
                    rest: matches!(arity, Arity::Variadic(_)).then_some(Type::Any),
                    ret: Type::Unknown,
                    parameters: None,
                    nil_preserving: false,
                })
                .collect(),
        )
    })
}

impl Model {
    fn partial_check_candidate(
        &self,
        form: &Form,
        globals: &Globals,
        method: bool,
        extern_calls: bool,
    ) -> bool {
        // This pass selects bodies to check. The checker still resolves
        // lexical bindings and proves the operand types within each body.
        !symbols_match(form, &mut |name| {
            let (namespace, local) = self.names.resolve_parts(name);
            let builtin = if method {
                (method_operator(namespace, local)
                    && (namespace != "clojure.string" || self.names.loads_library(namespace)))
                    || (namespace == "clojure.core" && INDEX_OPERATORS.contains(&local))
            } else {
                partial_builtin_operator_parts(namespace, local)
                    || (namespace == "clojure.core" && INDEX_OPERATORS.contains(&local))
                    // Bare member names can occur in an explicit dot form.
                    || is_modeled_string_member(name.strip_prefix('.').unwrap_or(name))
            };
            !builtin
                && !(extern_calls
                    && matches!(self.declared_value(name, globals, form.span.start.offset),
                        Some(DeclaredValue::Function(contract))
                            if contract.origin.kind == ContractKind::Extern
                                && self.partial_extern_available(globals, &contract.origin, false)))
        })
    }

    fn partial_extern_available(
        &self,
        globals: &Globals,
        origin: &ContractOrigin,
        check_source_arities: bool,
    ) -> bool {
        let Some((namespace, _)) = origin.name.split_once('/') else {
            return false;
        };
        if namespace != self.namespace() && !self.names.loads_library(namespace) {
            return false;
        }
        if !globals.project_namespaces.contains(namespace) {
            return true;
        }
        // Source must establish an ordinary call when it is in the project.
        // An extern alone cannot make a known macro's arguments eager.
        let Some(arities) = globals
            .exports
            .get_var(namespace, &origin.name)
            .filter(|_| origin.kind == ContractKind::Extern)
            .and_then(|exports| exports.unchecked_arities(&origin.name))
        else {
            return false;
        };
        if !check_source_arities {
            return true;
        }
        let Some(ExternalDeclaration::Function(contract)) =
            globals.extern_declaration(&origin.name)
        else {
            return false;
        };
        contract.signatures.iter().all(|signature| {
            arities.iter().any(|arity| match signature.arity() {
                Arity::Fixed(count) => arity.accepts(count),
                Arity::Variadic(count) => matches!(arity, Arity::Variadic(min) if *min <= count),
            })
        })
    }
}

impl Checker<'_> {
    pub(in crate::checker::model) fn untyped_clause(&mut self, clause: &Clause<'_>, env: &Env) {
        self.check_untyped_clause(clause, env, false);
    }

    fn check_untyped_clause(&mut self, clause: &Clause<'_>, env: &Env, discard_result: bool) {
        let diagnostics_start = self.diagnostics.len();
        self.partial_method_opaque = false;
        let args = vec![Value::new(Type::Unknown); clause.parameters().count()];
        self.check_function_body(clause, args, env, None, discard_result);
        // An opaque form may change which operations are reached or which vars are called.
        if self.partial_method_opaque {
            self.diagnostics.truncate(diagnostics_start);
            self.type_query = None;
        }
    }

    pub(in crate::checker) fn partial_contract_visible(&self, origin: &ContractOrigin) -> bool {
        let verify_arity = self.untyped_binding_budget.is_some();
        (self.partial_scope.is_none() && !verify_arity)
            || !matches!(
                origin.kind,
                ContractKind::Extern | ContractKind::ExternLiteral
            )
            || self
                .model
                .partial_extern_available(self.globals, origin, verify_arity)
    }

    pub(in crate::checker) fn allows_partial_call(&self, head: &Form, env: &Env) -> bool {
        let Some(shadowed) = self.partial_scope.as_deref() else {
            return true;
        };
        let Some(name) = head.symbol() else {
            return !self.partial_method_body && head.keyword().is_some();
        };
        if self.partial_method_body && !matches!(&head.kind, Kind::Symbol(_)) {
            return false;
        }
        if matches!(name, "if" | "do" | "quote" | "throw" | "let*" | "fn*")
            || (!self.partial_method_body
                && (name == "." || name.strip_prefix('.').is_some_and(is_modeled_string_member)))
        {
            return true;
        }
        if env.contains_key(name) {
            return !self.partial_method_body;
        }
        let (namespace, local) = self.model.names.resolve_parts(name);
        if self.partial_method_body
            && namespace == "clojure.string"
            && !self.model.names.loads_library(namespace)
        {
            return false;
        }
        let modeled = partial_builtin_operator_parts(namespace, local)
            || (namespace == "clojure.core"
                && ((self.model.can_use_standard_core(name, self.globals)
                    && (INDEX_OPERATORS.contains(&local)
                        || (self.partial_method_body && CORE_METHOD_OPERATORS.contains(&local))
                        || matches!(
                            local,
                            "mapv" | "count" | "first" | "inc" | "dec" | "min" | "max" | "atom"
                        )))
                    || matches!(
                        local,
                        "let"
                            | "if-not"
                            | "when"
                            | "when-not"
                            | "or"
                            | "and"
                            | "get"
                            | "get-in"
                            | "contains?"
                            | "identity"
                            | "nil?"
                            | "some?"
                            | "="
                            | "str"
                            | "long"
                            | "re-pattern"
                            | "re-find"
                            | "re-matches"
                            | "some->"
                            | "some->>"
                    )));
        if modeled && !shadowed.contains(name) {
            return true;
        }
        if self.partial_method_body {
            return false;
        }
        match self
            .model
            .declared_value(name, self.globals, head.span.start.offset)
        {
            Some(DeclaredValue::Function(contract)) => {
                self.partial_contract_visible(&contract.origin)
            }
            Some(DeclaredValue::UncheckedFunction(function)) => function.arities.is_some(),
            _ => false,
        }
    }
}

fn retained_body_coverage(diagnostic: &Diagnostic) -> bool {
    diagnostic.code == "PNX9001"
        && diagnostic.contract.as_ref().is_some_and(|origin| {
            origin.kind == ContractKind::RecordFactory
                || (origin.kind == ContractKind::Builtin
                    && matches!(
                        origin.name.as_str(),
                        "clojure.core/name"
                            | "clojure.core/namespace"
                            | "clojure.core/symbol"
                            | "clojure.core/key"
                            | "clojure.core/val"
                            | "clojure.core/iterator-seq"
                            | "clojure.core/enumeration-seq"
                            | "clojure.core/reduce-kv"
                            | "clojure.core/reset!"
                            | "clojure.core/conj"
                            | CORE_FORMAT
                    ))
        })
}

fn retained_java_finding(diagnostic: &Diagnostic) -> bool {
    matches!(diagnostic.code.as_str(), "PNX2339" | "PNX2554" | "PNX9001")
        && diagnostic.contract.as_ref().is_some_and(|origin| {
            origin.kind == ContractKind::Builtin && origin.name.contains("/.")
        })
}

fn method_operator(namespace: &str, local: &str) -> bool {
    match namespace {
        "clojure.core" => CORE_METHOD_OPERATORS.contains(&local),
        "clojure.string" => STRING_OPERATORS.contains(&local),
        _ => false,
    }
}

fn partial_builtin_operator(name: &str) -> bool {
    name.split_once('/')
        .is_some_and(|(namespace, local)| partial_builtin_operator_parts(namespace, local))
}

fn partial_builtin_operator_parts(namespace: &str, local: &str) -> bool {
    match namespace {
        "clojure.core" => matches!(
            local,
            "key" | "keyword" | "name" | "namespace" | "val" | "subs" | "reset!" | "symbol"
        ),
        "clojure.string" => STRING_OPERATORS.contains(&local),
        "java.lang.String" => is_modeled_string_member(local),
        _ => false,
    }
}
