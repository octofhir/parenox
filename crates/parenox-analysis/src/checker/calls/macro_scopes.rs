//! Scope descriptions introduce bindings without claiming expansion semantics.
mod malli;

use crate::Diagnostic;
use crate::checker::{Checker, Env, Value};
use crate::checker::{
    bindings::raw_local_symbol,
    calls::arity_counts,
    function_forms::function_clauses,
    model::{MacroScope, function_parts},
    signature_bindings,
};
use crate::reader::{Form, Kind, Span};
use crate::types::Type;

const MAX_MACRO_SCOPE_DEPTH: usize = 16;

impl Checker<'_> {
    pub(in crate::checker) fn macro_scope(
        &mut self,
        scope: &MacroScope,
        args: &[Form],
        span: Span,
        env: &Env,
        top_level: bool,
    ) -> Value {
        if self.macro_scope_depth >= MAX_MACRO_SCOPE_DEPTH {
            return self.macro_gap(
                scope,
                span,
                format!("Macro scope nesting limit ({MAX_MACRO_SCOPE_DEPTH}) exceeded"),
            );
        }
        match scope {
            MacroScope::LetLike(_) => self.let_like_scope(scope, args, span, env),
            MacroScope::MalliFn { .. } if top_level => {
                self.malli_fn_like_scope(scope, args, span, env)
            }
            MacroScope::MalliFn { .. } => self.macro_gap(
                scope,
                span,
                "Malli function scope requires a top-level declaration",
            ),
            MacroScope::FnLike { .. } => self.fn_like_scope(scope, args, span, env),
        }
    }

    fn lexical_macro_body(&self) -> Checker<'_> {
        let mut checker = Checker::new(self.model, self.globals, self.source);
        checker.macro_scope_depth = self.macro_scope_depth + 1;
        checker.unchecked_local_vars = self.unchecked_local_vars;
        checker
    }

    fn let_like_scope(
        &mut self,
        scope: &MacroScope,
        args: &[Form],
        span: Span,
        env: &Env,
    ) -> Value {
        let Some((vector, body)) = args.split_first() else {
            return self.macro_gap(scope, span, "A :let-like macro requires a binding vector");
        };
        let Some(bindings) = vector.vector() else {
            return self.macro_gap(
                scope,
                vector.span,
                "A :let-like macro requires a binding vector",
            );
        };
        let (pairs, remainder) = bindings.as_chunks::<2>();
        if !remainder.is_empty() {
            return self.macro_gap(
                scope,
                vector.span,
                "A :let-like macro requires binding/value pairs",
            );
        }
        for [binding, _] in pairs {
            if raw_local_symbol(binding).is_none()
                && !matches!(
                    binding.without_metadata().kind,
                    Kind::Map(_) | Kind::Vector(_)
                )
            {
                return self.macro_gap(
                    scope,
                    binding.span,
                    "A :let-like macro requires a symbol or destructuring pattern",
                );
            }
        }

        // Speculative traversal reuses the usual lexical rules, but must not
        // affect the caller's effects, recur targets or inference budgets.
        let mut lexical = self.lexical_macro_body();
        let mut local = env.clone();
        for [binding, init] in pairs {
            lexical.infer_path(init, &local, false, false);
            lexical.inspect_path(false, |checker| {
                checker.bind(binding, Value::new(Type::Unknown), &mut local);
            });
        }
        for form in body {
            lexical.infer_path(form, &local, false, false);
        }
        self.finish_macro_scope(scope, span, lexical.diagnostics, false)
    }

    fn fn_like_scope(&mut self, scope: &MacroScope, args: &[Form], span: Span, env: &Env) -> Value {
        let Some((name, tail)) = args.split_first() else {
            return self.macro_gap(
                scope,
                span,
                "A :fn-like macro requires a declaration name and parameters",
            );
        };
        if name.keyword().is_none() && name.symbol().is_none() {
            return self.macro_gap(
                scope,
                name.span,
                "A :fn-like macro requires a literal keyword or symbol name",
            );
        }
        let (arms, _) = function_parts(tail);
        if arms.first().and_then(Form::vector).is_none() {
            return self.macro_gap(
                scope,
                arms.first().map_or(span, |form| form.span),
                "A :fn-like macro requires a parameter vector",
            );
        }
        let Ok(clauses) = function_clauses(arms, span) else {
            return self.macro_gap(
                scope,
                arms[0].span,
                "The :fn-like macro's parameters or body are invalid",
            );
        };
        let mut lexical = self.lexical_macro_body();
        let signatures = scope.signatures();
        for (arity, clause) in &clauses {
            if let Some(signatures) = signatures {
                let Some(signature) = signatures
                    .iter()
                    .find(|signature| signature.arity() == *arity)
                else {
                    lexical.error(
                        "PNX2554",
                        clause.parameter_vector.span,
                        format!(
                            "Function-shaped body expects {} parameters, got {arity}",
                            arity_counts(signatures.iter().map(|signature| signature.arity()))
                        ),
                    );
                    continue;
                };
                let values = signature_bindings(signature, false);
                let result = lexical.function_body(clause, values, env, None);
                let result_span = clause.body.last().map_or(clause.span, |form| form.span);
                lexical.expect_contract(
                    &result,
                    &signature.ret,
                    result_span,
                    &format!("Return value of {} body", scope.origin().name),
                    Some(scope.origin()),
                );
            } else {
                let values = vec![Value::new(Type::Unknown); clause.bindings().len()];
                lexical.inspect_path(false, |checker| {
                    checker.function_body(clause, values, env, None)
                });
            }
        }
        self.finish_macro_scope(scope, span, lexical.diagnostics, signatures.is_some())
    }

    fn finish_macro_scope(
        &mut self,
        scope: &MacroScope,
        span: Span,
        diagnostics: Vec<Diagnostic>,
        typed: bool,
    ) -> Value {
        self.diagnostics
            .extend(diagnostics.into_iter().filter_map(|mut diagnostic| {
                if !typed && !matches!(diagnostic.code.as_str(), "PNX2304" | "PNX9009") {
                    return None;
                }
                diagnostic
                    .contract
                    .get_or_insert_with(|| scope.origin().clone());
                Some(diagnostic)
            }));
        self.macro_gap(
            scope,
            span,
            if typed {
                format!("Macro {} has a function-body signature; expansion result and effects are unknown", scope.origin().name)
            } else {
                format!("Only lexical scope was checked for macro {}; result and effects are unknown", scope.origin().name)
            },
        )
    }

    pub(in crate::checker) fn macro_gap(
        &mut self,
        scope: &MacroScope,
        span: Span,
        message: impl Into<String>,
    ) -> Value {
        let mut diagnostic = Diagnostic::new("PNX9009", span, message);
        diagnostic.contract = Some(scope.origin().clone());
        self.diagnostics.push(diagnostic);
        self.may_throw();
        Value::new(Type::Unknown)
    }
}
