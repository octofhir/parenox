//! Function body contracts from an explicitly declared Malli macro scope.
use super::{Checker, Env, MacroScope, Value};
use crate::checker::{
    function_forms::{ClauseMode, function_clause_with_parameters},
    model::function_parts,
};
use crate::reader::{Form, Span};
use crate::types::{ExtraFields, IntegerType, MapType, Type};

impl Checker<'_> {
    pub(super) fn malli_fn_like_scope(
        &mut self,
        scope: &MacroScope,
        args: &[Form],
        span: Span,
        env: &Env,
    ) -> Value {
        let Some((name, tail)) = args.split_first() else {
            return self.macro_gap(scope, span, "A :malli-fn-like macro needs a function name");
        };
        if name
            .symbol()
            .is_none_or(|name| name.contains('/') && name != "/")
        {
            return self.macro_gap(scope, name.span, "Expected an unqualified function name");
        }
        let Ok((return_schema, tail)) = inline_schema(tail) else {
            return self.macro_gap(scope, span, "Expected a return schema after :-");
        };
        let (arms, _) = function_parts(tail);
        let [parameters, body @ ..] = arms else {
            return self.macro_gap(scope, span, "Expected a parameter vector and function body");
        };
        let Some(mut params) = parameters.vector() else {
            return self.macro_gap(
                scope,
                parameters.span,
                "Expected a single Malli parameter vector",
            );
        };
        let mut bindings = Vec::new();
        let mut values = Vec::new();
        while let Some((parameter, tail)) = params.split_first() {
            if parameter.symbol() == Some("&") {
                return self.macro_gap(
                    scope,
                    parameter.span,
                    "Variadic Malli parameters are unchecked",
                );
            }
            let Ok((schema, tail)) = inline_schema(tail) else {
                return self.macro_gap(
                    scope,
                    parameter.span,
                    "Expected an argument schema after :-",
                );
            };
            params = tail;
            bindings.push(parameter.clone());
            values.push(Value::new(
                self.malli_schema(scope, schema).unwrap_or(Type::Unknown),
            ));
        }
        let return_type = self.malli_schema(scope, return_schema);
        let clause = match function_clause_with_parameters(
            parameters,
            &bindings,
            body,
            span,
            ClauseMode::Checked,
        ) {
            Ok(clause) => clause,
            Err(diagnostic) => return self.macro_gap(scope, diagnostic.span, diagnostic.message),
        };
        let mut lexical = self.lexical_macro_body();
        // This adapter checks bodies without adding their generated Vars to the
        // source interface. Earlier opaque forms can also introduce local Vars.
        lexical.unchecked_local_vars = self
            .globals
            .has_incomplete_var_inventory(self.model.namespace());
        let result = lexical.check_function_body(&clause, values, env, None, return_type.is_none());
        if let Some(expected) = &return_type {
            let result_span = clause.body.last().map_or(clause.span, |form| form.span);
            lexical.expect_contract(
                &result,
                expected,
                result_span,
                &format!("Return value of {} body", scope.origin().name),
                Some(scope.origin()),
            );
        }
        self.finish_macro_scope(scope, span, lexical.diagnostics, true)
    }

    fn malli_schema(&mut self, scope: &MacroScope, schema: Option<&Form>) -> Option<Type> {
        let schema = schema?;
        let ty = schema_type(schema);
        if ty.is_none() {
            self.macro_gap(scope, schema.span, "This inline Malli schema is unchecked");
        }
        ty
    }
}

fn inline_schema(forms: &[Form]) -> Result<(Option<&Form>, &[Form]), Span> {
    match forms {
        [marker, schema, tail @ ..] if marker.keyword() == Some(":-") => Ok((Some(schema), tail)),
        [marker] if marker.keyword() == Some(":-") => Err(marker.span),
        _ => Ok((None, forms)),
    }
}

fn schema_type(form: &Form) -> Option<Type> {
    if let Some(name) = form.keyword() {
        return Some(match name {
            ":any" => Type::Any,
            ":some" => Type::Any.without_nil(),
            ":nil" => Type::Nil,
            ":string" => Type::String,
            ":int" => Type::Integral(IntegerType::FIXED),
            ":boolean" => Type::Boolean,
            ":keyword" => Type::Keyword,
            ":symbol" => Type::Symbol,
            ":uuid" => Type::Uuid,
            ":map" => Type::Map(MapType {
                fields: Default::default(),
                extra: ExtraFields::Open,
            }),
            _ => return None,
        });
    }
    match form.vector()? {
        [head, item] if head.keyword() == Some(":maybe") => Some(schema_type(item)?.nilable()),
        [head, items @ ..] if head.keyword() == Some(":or") && !items.is_empty() => Some(
            Type::union(items.iter().map(schema_type).collect::<Option<Vec<_>>>()?),
        ),
        _ => None,
    }
}
