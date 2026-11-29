//! Checks for source functions that construct literal data.
use std::{borrow::Cow, collections::BTreeSet, sync::Arc};

use super::{Declarations, Function, Globals, Model};
use crate::ContractOrigin;
use crate::checker::{Checker, Env, LiteralContainer, Value, function_forms::Clause, nil_part};
use crate::reader::{Form, Kind, Span};
use crate::types::{
    Arity, MAX_TUPLE_ITEMS, MAX_TYPE_PARAMETERS, Parameter, Parameters, Signature, Type,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct InferredReturn {
    container: Option<LiteralContainer>,
    conditional: Option<ConditionalReturn>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ConditionalReturn {
    argument: usize,
    test: DataTest,
    truthy: (Type, Option<LiteralContainer>),
    falsey: (Type, Option<LiteralContainer>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DataTest {
    Truthiness,
    Nil,
    Some,
}

impl DataTest {
    fn evaluate(self, argument: &Type) -> Option<bool> {
        match self {
            Self::Truthiness if argument.truthy() == Type::Never => Some(false),
            Self::Truthiness if argument.falsey() == Type::Never => Some(true),
            Self::Truthiness => None,
            Self::Nil | Self::Some => {
                let nil = if argument.subtype_of(&Type::Nil) {
                    true
                } else if nil_part(argument) == Type::Never {
                    false
                } else {
                    return None;
                };
                Some(nil == matches!(self, Self::Nil))
            }
        }
    }
}

impl Model {
    pub(super) fn infer_data_signature(
        &mut self,
        declarations: &Declarations,
        name: &str,
        clause: &Clause<'_>,
        source: &str,
        globals: &Globals,
    ) -> Option<(Signature, InferredReturn)> {
        let conditional = self.constant_branches(declarations, clause, source, globals);
        let proven_body =
            conditional.is_some() || self.simple_data_let(declarations, clause, globals);
        let (result, parameters) =
            self.checked_data_body(name, clause, source, globals, proven_body)?;
        let ret = result.known;
        let mut binders = Vec::new();
        let args = parameters
            .into_iter()
            .map(|parameter| {
                if ret.mentions_parameter(&parameter) {
                    binders.push(parameter.clone());
                    Type::Parameter(parameter)
                } else {
                    Type::Any
                }
            })
            .collect();
        // The inferred signature must also round-trip through the supported
        // extern signature format.
        if binders.len() > MAX_TYPE_PARAMETERS
            || binders.iter().any(|parameter| {
                !ret.has_parameter_slot(parameter)
                    && !ret.has_structural_result_parameter(parameter)
            })
        {
            return None;
        }
        let signature = Signature {
            args,
            rest: None,
            ret,
            parameters: (!binders.is_empty()).then(|| {
                Arc::new(Parameters {
                    binders: binders.into_boxed_slice(),
                    output: None,
                })
            }),
            nil_preserving: false,
        };
        Some((
            signature,
            InferredReturn {
                container: result.literal_container,
                conditional,
            },
        ))
    }

    fn constant_branches(
        &mut self,
        declarations: &Declarations,
        clause: &Clause<'_>,
        source: &str,
        globals: &Globals,
    ) -> Option<ConditionalReturn> {
        let [
            Form {
                kind: Kind::List(items),
                ..
            },
        ] = clause.body
        else {
            return None;
        };
        let [head, test, yes, no @ ..] = items.as_slice() else {
            return None;
        };
        if no.len() > 1
            || !self.data_expression(yes, &[])
            || !no.iter().all(|form| self.data_expression(form, &[]))
        {
            return None;
        }
        let Kind::Symbol(operator) = &head.kind else {
            return None;
        };
        let (truthy_form, falsey_form) = if operator == "if" {
            (Some(yes), no.first())
        } else if no.is_empty() {
            let (core, positive) = match self.names.resolve_parts(operator) {
                ("clojure.core", "when") => ("when", true),
                ("clojure.core", "when-not") => ("when-not", false),
                _ => return None,
            };
            if !self.standard_data_operator(declarations, clause, head, core, globals) {
                return None;
            }
            if positive {
                (Some(yes), None)
            } else {
                (None, Some(yes))
            }
        } else {
            return None;
        };
        let (test, name) = match &test.kind {
            Kind::Symbol(name) => (DataTest::Truthiness, name.as_str()),
            Kind::List(items) => {
                let [operator, operand] = items.as_slice() else {
                    return None;
                };
                let (Kind::Symbol(spelling), Kind::Symbol(name)) = (&operator.kind, &operand.kind)
                else {
                    return None;
                };
                let (core, test) = match self.names.resolve_parts(spelling) {
                    ("clojure.core", "nil?") => ("nil?", DataTest::Nil),
                    ("clojure.core", "some?") => ("some?", DataTest::Some),
                    _ => return None,
                };
                if !self.standard_data_operator(declarations, clause, operator, core, globals) {
                    return None;
                }
                (test, name.as_str())
            }
            _ => return None,
        };
        let argument = clause
            .parameters()
            .position(|form| form.symbol() == Some(name))?;
        let mut checker = Checker::new(self, globals, source);
        let env = Env::new();
        let mut branch = |form: Option<&Form>| {
            form.map_or_else(|| Value::new(Type::Nil), |form| checker.infer(form, &env))
        };
        let truthy = branch(truthy_form);
        let falsey = branch(falsey_form);
        (checker.diagnostics.is_empty()
            && !truthy.known.contains_unknown()
            && !falsey.known.contains_unknown())
        .then_some(ConditionalReturn {
            argument,
            test,
            truthy: (truthy.known, truthy.literal_container),
            falsey: (falsey.known, falsey.literal_container),
        })
    }

    fn simple_data_let(
        &mut self,
        declarations: &Declarations,
        clause: &Clause<'_>,
        globals: &Globals,
    ) -> bool {
        let [
            Form {
                kind: Kind::List(items),
                ..
            },
        ] = clause.body
        else {
            return false;
        };
        let [operator, bindings, body] = items.as_slice() else {
            return false;
        };
        if !matches!(&operator.kind, Kind::Symbol(name) if self.names.resolve_parts(name) == ("clojure.core", "let"))
        {
            return false;
        }
        let Kind::Vector(bindings) = &bindings.kind else {
            return false;
        };
        let (bindings, remainder) = bindings.as_chunks::<2>();
        if !remainder.is_empty() || bindings.len() > MAX_TUPLE_ITEMS {
            return false;
        }
        let Some(mut locals) = clause
            .parameters()
            .map(Form::symbol)
            .collect::<Option<Vec<_>>>()
        else {
            return false;
        };
        for [binding, initializer] in bindings {
            let Kind::Symbol(local) = &binding.kind else {
                return false;
            };
            if local == "&"
                || local.contains(['/', '.'])
                || !self.data_expression(initializer, &locals)
            {
                return false;
            }
            locals.push(local);
        }
        self.data_expression(body, &locals)
            && self.standard_data_operator(declarations, clause, operator, "let", globals)
    }

    fn standard_data_operator(
        &mut self,
        declarations: &Declarations,
        clause: &Clause<'_>,
        operator: &Form,
        core: &'static str,
        globals: &Globals,
    ) -> bool {
        let Some(spelling) = operator.symbol() else {
            return false;
        };
        if clause
            .parameters()
            .any(|form| form.symbol() == Some(spelling))
            || self.names.runtime_alias_gap(spelling).is_some()
            || !declarations.is_unshadowed_core_operator(&self.source_forms, operator, core)
            || declarations.has_var_metadata_writes(&self.source_forms)
            || self.check_project_core(globals)
        {
            return false;
        }
        let written = globals.has_root_write("clojure.core", core);
        self.data_core_writes.insert(core, written);
        // A direct JVM nil? call uses inline metadata instead of the Var root.
        !written || core == "nil?"
    }

    pub(in crate::checker) fn inferred_result(
        &self,
        globals: &Globals,
        origin: &ContractOrigin,
        args: &[(Value, Span)],
    ) -> Option<(Option<Type>, Option<LiteralContainer>)> {
        let contract = self
            .functions
            .get(&origin.name)
            .and_then(|function| function.contract.as_ref())
            .or_else(|| {
                let super::DeclaredValue::Function(contract) =
                    globals.declared_value(&origin.name)?
                else {
                    return None;
                };
                Some(contract)
            })?;
        if contract.origin.as_ref() != origin {
            return None;
        }
        let result = contract.inferred_return.as_ref()?;
        let branch = result.conditional.as_ref().and_then(|conditional| {
            let argument = &args.get(conditional.argument)?.0.known;
            if conditional.test.evaluate(argument)? {
                Some(&conditional.truthy)
            } else {
                Some(&conditional.falsey)
            }
        });
        Some(branch.map_or_else(
            || (None, result.container.clone()),
            |(ty, proof)| (Some(ty.clone()), proof.clone()),
        ))
    }

    pub(super) fn inert_function_metadata(
        &self,
        mut name: &Form,
        attrs: [Option<&Form>; 2],
    ) -> bool {
        while let Kind::Metadata(metadata, target) = &name.kind {
            if !matches!(metadata.kind, Kind::Map(_)) || !self.data_expression(metadata, &[]) {
                return false;
            }
            name = target;
        }
        attrs
            .into_iter()
            .flatten()
            .all(|form| self.data_expression(form, &[]))
    }

    pub(super) fn check_data_functions(&mut self, source: &str, globals: &Globals) {
        self.checked_data_functions = self
            .functions
            .values()
            .filter(|function| self.check_data_function(function, source, globals))
            .map(|function| function.name.clone())
            .collect();
    }

    fn check_data_function(&self, function: &Function, source: &str, globals: &Globals) -> bool {
        if !function.data_body_eligible || function.arities.len() != 1 {
            return false;
        }
        let Some(&Arity::Fixed(count)) = function.arities.keys().next() else {
            return false;
        };
        let clause = self.source_clause(function, Arity::Fixed(count));
        self.checked_data_body(&function.name, &clause, source, globals, false)
            .is_some()
    }

    fn checked_data_body(
        &self,
        function: &str,
        clause: &Clause<'_>,
        source: &str,
        globals: &Globals,
        proven_body: bool,
    ) -> Option<(Value, Vec<Arc<Parameter>>)> {
        let [body] = clause.body else {
            return None;
        };
        let mut names = Vec::new();
        for param in clause.parameters() {
            let Kind::Symbol(name) = &param.kind else {
                return None;
            };
            if names.contains(&name.as_str()) {
                return None;
            }
            names.push(name.as_str());
        }
        if !proven_body && !self.data_expression(body, &names) {
            return None;
        }

        let parameters: Vec<_> = names
            .into_iter()
            .map(|name| {
                Arc::new(Parameter {
                    owner: function.into(),
                    name: name.into(),
                    upper: None,
                })
            })
            .collect();
        let args = parameters
            .iter()
            .map(|parameter| Value::new(Type::Parameter(parameter.clone())))
            .collect();
        let mut checker = Checker::new(self, globals, source);
        let result = checker.function_body(clause, args, &Env::new(), None);
        (checker.diagnostics.is_empty()
            && result.known != Type::Never
            && !result.known.contains_unknown())
        .then_some((result, parameters))
    }

    fn data_expression(&self, form: &Form, params: &[&str]) -> bool {
        match &form.kind {
            Kind::Nil
            | Kind::Bool(_)
            | Kind::Number
            | Kind::SymbolicNumber(_)
            | Kind::Character(_)
            | Kind::String(_)
            | Kind::Utf16String(_) => true,
            Kind::Keyword(key) => self.data_keyword(key).is_some(),
            Kind::Symbol(name) => params.contains(&name.as_str()),
            Kind::List(items) => match items.as_slice() {
                [head, operands @ ..]
                    if matches!(&head.kind, Kind::Symbol(name) if name == "if")
                        && (2..=3).contains(&operands.len()) =>
                {
                    operands
                        .iter()
                        .all(|item| self.data_expression(item, params))
                }
                _ => false,
            },
            Kind::Vector(items) => {
                items.len() <= MAX_TUPLE_ITEMS
                    && items.iter().all(|item| self.data_expression(item, params))
            }
            Kind::Map(entries) => {
                let (pairs, remainder) = entries.as_chunks::<2>();
                let mut keys = BTreeSet::new();
                remainder.is_empty()
                    && pairs.iter().all(|[key, value]| {
                        let Kind::Keyword(key) = &key.kind else {
                            return false;
                        };
                        self.data_keyword(key).is_some_and(|key| keys.insert(key))
                            && self.data_expression(value, params)
                    })
            }
            _ => false,
        }
    }

    fn data_keyword<'a>(&self, key: &'a str) -> Option<Cow<'a, str>> {
        if key.starts_with("::") {
            self.validation_key(key).map(Cow::Owned)
        } else {
            Some(Cow::Borrowed(key))
        }
    }
}
