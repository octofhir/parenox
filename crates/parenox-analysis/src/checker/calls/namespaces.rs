//! Checks on explicit operations that change namespace mappings.
use super::{
    Checker, Env, Form, Span, Type, Value, call_returns, has_closed_scalar_class, nil_part,
};
use crate::checker::flow::narrow_by_type;
use crate::{ContractOrigin, Diagnostic};

const NS_UNMAP: &str = "clojure.core/ns-unmap";

impl Checker<'_> {
    pub(super) fn ns_unmap(&mut self, forms: &[Form], head: Span, span: Span, env: &Env) -> Value {
        if forms.len() != 2 {
            return self.reject_runtime_arity(
                forms,
                span,
                env,
                format!("{NS_UNMAP} expects 2 arguments, got {}", forms.len()),
            );
        }
        let args: Vec<_> = self.eval_args(forms, env, true).collect();
        if !call_returns(&args) {
            return Value::new(Type::Never);
        }
        let [(namespace, ns_span), (name, name_span)] = args.as_slice() else {
            unreachable!("arity was checked")
        };
        if has_closed_scalar_class(&namespace.known)
            && narrow_by_type(&namespace.known, &Type::Symbol, true) == Type::Never
        {
            if nil_part(&namespace.known) != Type::Never {
                self.null_pointer();
            }
            if !namespace.known.subtype_of(&Type::Nil) {
                self.class_cast();
            }
            self.ns_unmap_mismatch(*ns_span, "Argument 1", "Namespace | Symbol", namespace);
            return Value::new(Type::Never);
        }

        // A symbol can name a namespace that is absent at runtime.
        self.may_throw();
        if !name.known.subtype_of(&Type::SimpleSymbol) {
            if has_closed_scalar_class(&name.known)
                && narrow_by_type(&name.known, &Type::SimpleSymbol, true) == Type::Never
            {
                self.ns_unmap_mismatch(*name_span, "Argument 2", "Unqualified symbol", name);
                return Value::new(Type::Never);
            }
            self.ns_unmap_gap(
                *name_span,
                "Cannot verify the namespace mapping name is an unqualified symbol",
            );
        } else {
            self.ns_unmap_gap(
                head,
                "Namespace mapping changes through ns-unmap are unchecked",
            );
        }
        self.withhold_literals_after_opaque_form();
        Value::new(Type::Nil)
    }

    fn ns_unmap_mismatch(&mut self, span: Span, argument: &str, expected: &str, value: &Value) {
        let mut diagnostic = Diagnostic::type_mismatch(
            span,
            &format!("{argument} of {NS_UNMAP}"),
            expected.into(),
            value.ty.to_string(),
        );
        diagnostic.contract = Some(ContractOrigin::builtin(NS_UNMAP));
        self.diagnostics.push(diagnostic);
    }

    fn ns_unmap_gap(&mut self, span: Span, message: &str) {
        let mut diagnostic = Diagnostic::analysis_gap("PNX9001", span, message);
        diagnostic.contract = Some(ContractOrigin::builtin(NS_UNMAP));
        self.diagnostics.push(diagnostic);
    }
}
