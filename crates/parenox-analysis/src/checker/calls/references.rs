//! JVM atom updates and deferred watch callbacks.
use super::{
    Callable, Checker, Env, Form, InlineFunction, LiteralContainer, PreparedCallable, Span, Type,
    Value, WrittenBuiltin, builtin_arities, callable_predicate, has_closed_scalar_class,
    key_callable_name, nil_part,
};
use crate::checker::function_forms::{fn_star_clauses, function_clauses};
use crate::{ContractOrigin, Diagnostic};

const ADD_WATCH: &str = "clojure.core/add-watch";
pub(super) const RESET_ATOM: &str = "clojure.core/reset!";
const WATCH_ARITY: usize = 4;

#[derive(Default)]
struct ResetTargets {
    atom: bool,
    opaque: bool,
    rejected: bool,
}

impl Checker<'_> {
    pub(super) fn reset_atom(
        &mut self,
        args: &[(Value, Span)],
        written: Option<WrittenBuiltin<'_>>,
    ) -> Value {
        let [(target, span), (value, _)] = args else {
            unreachable!("reset! arity was checked");
        };
        let mut targets = ResetTargets::default();
        self.atom_reset_targets(
            &target.known,
            target.literal_container.as_ref(),
            &mut targets,
        );
        if targets.rejected {
            let mut diagnostic = Diagnostic::type_mismatch(
                *span,
                "Argument 1 of clojure.core/reset!",
                "clojure.lang.IAtom".into(),
                target.ty.to_string(),
            );
            diagnostic.notes.clone_from(&target.notes);
            self.diagnostics.push(diagnostic);
        }
        let message = if targets.opaque {
            "Cannot prove the reference implements the JVM reset! contract"
        } else if targets.atom {
            if written.is_some_and(|call| self.fresh_atom(&call.operands[0], call.env)) {
                return value.clone();
            }
            "Validators and watch callbacks on reset! are unchecked"
        } else {
            return Value::new(Type::Never);
        };
        self.may_throw();
        let mut diagnostic = Diagnostic::analysis_gap("PNX9001", *span, message);
        diagnostic.contract = Some(ContractOrigin::builtin(RESET_ATOM));
        self.diagnostics.push(diagnostic);
        if targets.opaque {
            Value::new(Type::Unknown)
        } else {
            value.clone()
        }
    }

    fn atom_reset_targets(
        &mut self,
        ty: &Type,
        proof: Option<&LiteralContainer>,
        targets: &mut ResetTargets,
    ) {
        match ty {
            Type::Never => {}
            Type::JvmAtom => targets.atom = true,
            Type::Nil => {
                self.null_pointer();
                targets.rejected = true;
            }
            Type::Union(parts) => {
                for ty in parts {
                    self.atom_reset_targets(ty, proof, targets);
                }
            }
            Type::Parameter(parameter) if let Some(upper) = &parameter.upper => {
                self.atom_reset_targets(upper, proof, targets);
            }
            ty if has_closed_scalar_class(ty)
                || matches!(ty, Type::Uuid | Type::JvmArray(_) | Type::JvmMultiFn)
                || proof.is_some_and(|proof| proof.proves_ordinary_collection_class(ty)) =>
            {
                self.class_cast();
                targets.rejected = true;
            }
            _ => targets.opaque = true,
        }
    }

    fn fresh_atom(&self, form: &Form, env: &Env) -> bool {
        matches!(
            &form.kind,
            crate::reader::Kind::List(items)
                if matches!(items.as_slice(), [operator, _]
                    if self.standard_core_name(operator, env).as_deref() == Some("clojure.core/atom"))
        )
    }

    pub(super) fn add_watch(
        &mut self,
        operands: &[Form],
        head: Span,
        span: Span,
        env: &Env,
    ) -> Value {
        let [target, key, callback] = operands else {
            return self.reject_runtime_arity(
                operands,
                span,
                env,
                format!("{ADD_WATCH} expects 3 arguments, got {}", operands.len()),
            );
        };
        let target_value = self.infer(target, env);
        let key_value = self.infer_path(key, env, !target_value.stops_evaluation(), false);
        let reachable = !target_value.stops_evaluation() && !key_value.stops_evaluation();
        let prepared =
            self.inspect_path(reachable, |checker| checker.prepare_callable(callback, env));
        // The callback expression runs now. Its body is compiled now but runs
        // only when a change to the reference triggers this watch.
        self.call_prepared(&prepared, Vec::new(), span, env, false);
        self.withhold_callback_facts(&prepared, env);
        if !reachable || !prepared.returns() {
            return Value::new(Type::Never);
        }

        let ty = &target_value.known;
        let proven_atom = *ty == Type::JvmAtom;
        if let Callable::Value(value) = &prepared.kind
            && nil_part(&value.known) == Type::Never
            && callable_predicate(&value.known, value.literal_container.as_ref(), true)
                == Type::Bool(false)
        {
            self.class_cast();
            self.watch_mismatch(callback.span, "Argument 3", "IFn or Nil", value);
            return Value::new(Type::Never);
        }
        if crate::checker::flow::narrow_by_type(ty, &Type::JvmAtom, true) == Type::Never
            && (has_closed_scalar_class(ty)
                || matches!(ty, Type::Uuid | Type::JvmArray(_) | Type::JvmMultiFn)
                || target_value
                    .literal_container
                    .as_ref()
                    .is_some_and(|proof| proof.proves_ordinary_collection_class(ty)))
        {
            if nil_part(ty) != Type::Never {
                self.null_pointer();
            }
            if !ty.subtype_of(&Type::Nil) {
                self.class_cast();
            }
            self.watch_mismatch(
                target.span,
                "Argument 1",
                "clojure.lang.IRef",
                &target_value,
            );
            return Value::new(Type::Never);
        }

        if !proven_atom {
            self.may_throw();
            self.watch_gap(
                target.span,
                format!(
                    "Cannot prove {} supports the JVM watch contract",
                    target_value.ty
                ),
            );
            return target_value;
        }

        if !self.fresh_atom(target, env) || !known_watch_callback(&prepared) {
            self.may_throw();
        }
        match accepts_watch_arity(&prepared) {
            Some(false) => {
                let mut diagnostic = Diagnostic::new(
                    "PNX2554",
                    callback.span,
                    "An Atom watch callback must accept 4 arguments when the watch is notified",
                );
                diagnostic.contract = Some(ContractOrigin::builtin(ADD_WATCH));
                self.diagnostics.push(diagnostic);
            }
            Some(true) => {
                self.watch_gap(head, "Watch updates and callback execution are unchecked");
            }
            None => {
                self.watch_gap(
                    callback.span,
                    "Cannot prove the watch callback accepts 4 arguments",
                );
            }
        }
        target_value
    }

    fn watch_mismatch(&mut self, span: Span, argument: &str, expected: &str, value: &Value) {
        let mut diagnostic = Diagnostic::type_mismatch(
            span,
            &format!("{argument} of {ADD_WATCH}"),
            expected.into(),
            value.ty.to_string(),
        );
        diagnostic.notes = value.notes.clone();
        diagnostic.contract = Some(ContractOrigin::builtin(ADD_WATCH));
        self.diagnostics.push(diagnostic);
    }

    fn watch_gap(&mut self, span: Span, message: impl Into<String>) {
        let mut diagnostic = Diagnostic::analysis_gap("PNX9001", span, message);
        diagnostic.contract = Some(ContractOrigin::builtin(ADD_WATCH));
        self.diagnostics.push(diagnostic);
    }
}

fn known_watch_callback(callback: &PreparedCallable<'_, '_>) -> bool {
    match &callback.kind {
        Callable::Value(value) => {
            let non_nil = value.known.without_nil();
            non_nil == Type::Never
                || callable_predicate(&non_nil, value.literal_container.as_ref(), true)
                    == Type::Bool(true)
        }
        Callable::Scoped(scoped) => known_watch_callback(&scoped.target),
        _ => true,
    }
}

fn accepts_watch_arity(callback: &PreparedCallable<'_, '_>) -> Option<bool> {
    fn inline(body: InlineFunction<'_>, span: Span) -> Option<bool> {
        match body {
            InlineFunction::Literal(function) => Some(
                crate::types::Arity::new(function.required, function.variadic).accepts(WATCH_ARITY),
            ),
            InlineFunction::Function { parts, raw } => {
                let parts = match parts {
                    [head, arms @ ..] if head.symbol().is_some() => arms,
                    arms => arms,
                };
                let clauses = if raw {
                    fn_star_clauses(parts, span)
                } else {
                    function_clauses(parts, span)
                };
                Some(clauses.ok()?.keys().any(|arity| arity.accepts(WATCH_ARITY)))
            }
        }
    }

    match &callback.kind {
        Callable::Inline(body) => inline(*body, callback.span),
        Callable::Captured { function, .. } => {
            let (form, body) = function.syntax();
            inline(body, form.span)
        }
        Callable::Scoped(scoped) => accepts_watch_arity(&scoped.target),
        Callable::Private(function) => Some(
            function
                .arities
                .keys()
                .any(|arity| arity.accepts(WATCH_ARITY)),
        ),
        Callable::Unchecked { arities, .. } => Some(
            arities
                .counts
                .iter()
                .any(|arity| arity.accepts(WATCH_ARITY)),
        ),
        Callable::Builtin(name) => Some(
            builtin_arities(name)
                .iter()
                .any(|arity| arity.accepts(WATCH_ARITY)),
        ),
        Callable::Value(value) => match &value.known {
            Type::Nil => Some(true),
            Type::Function(signatures) => Some(
                signatures
                    .iter()
                    .any(|signature| signature.arity().accepts(WATCH_ARITY)),
            ),
            ty if key_callable_name(ty).is_some() => Some(false),
            _ => None,
        },
        _ => None,
    }
}
