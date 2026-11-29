//! Def initializers that use a loaded Var or call a function with a contract.
use std::sync::Arc;

use super::{Checker, Env, Globals, LiteralVar, Model, UncheckedFunction, Value, literal};
use crate::Diagnostic;
use crate::checker::has_evaluated_metadata;
use crate::checker::model::{Contract, DeclaredValue, LiteralExtern};
use crate::reader::{Form, Kind};
use crate::types::Type;

const MAX_INITIALIZER_ARGUMENTS: usize = 16;

#[derive(PartialEq, Eq)]
pub(in crate::checker::model) enum InitializerAlias {
    Source(LiteralVar),
    Extern(LiteralExtern),
    Function(Contract),
    UncheckedFunction(UncheckedFunction),
}

pub(super) enum QualifiedRead {
    Value(Value),
    UncheckedFunction(UncheckedFunction),
}

impl Globals {
    fn available_initializer_value(&self, qualified: &str) -> Option<DeclaredValue<'_>> {
        let (namespace, local) = qualified.split_once('/')?;
        if self.has_root_write(namespace, local) {
            return None;
        }
        self.declared_value(qualified)
    }

    pub(in crate::checker::model) fn initializer_contract(
        &self,
        qualified: &str,
    ) -> Option<&Contract> {
        let DeclaredValue::Function(contract) = self.available_initializer_value(qualified)? else {
            return None;
        };
        Some(contract)
    }

    pub(in crate::checker::model) fn initializer_alias(
        &self,
        qualified: &str,
    ) -> Option<InitializerAlias> {
        match self.available_initializer_value(qualified)? {
            DeclaredValue::Literal(value) if !matches!(value.ty, Type::Unknown | Type::Never) => {
                Some(InitializerAlias::Source(value.clone()))
            }
            DeclaredValue::ExternLiteral(value) => Some(InitializerAlias::Extern(value.clone())),
            DeclaredValue::Function(contract) => Some(InitializerAlias::Function(contract.clone())),
            DeclaredValue::UncheckedFunction(function) if function.arities.is_some() => {
                Some(InitializerAlias::UncheckedFunction(function.clone()))
            }
            _ => None,
        }
    }
}

impl Model {
    pub(super) fn loaded_initializer_var(&self, value: &Form) -> Option<String> {
        let Kind::Symbol(name) = &value.kind else {
            return None;
        };
        name.split_once('/')?;
        let (namespace, local) = self.names.resolve_parts(name);
        (namespace != self.namespace() && self.names.loads_library(namespace))
            .then(|| format!("{namespace}/{local}"))
    }

    fn unproved_initializer_var(&mut self, value: &Form) {
        let name = value
            .symbol()
            .expect("a loaded initializer Var is a symbol");
        self.diagnostics.push(Diagnostic::analysis_gap(
            "PNX9001",
            value.span,
            format!("Cannot prove the initialized type of {name}"),
        ));
    }

    pub(super) fn check_qualified_alias(
        &mut self,
        value: &Form,
        source: &str,
        globals: &Globals,
    ) -> Option<QualifiedRead> {
        let qualified = self.loaded_initializer_var(value)?;
        let alias = globals.initializer_alias(&qualified);
        let Some(known) = alias.as_ref() else {
            self.initializer_aliases.insert(qualified, None);
            self.unproved_initializer_var(value);
            return Some(QualifiedRead::Value(Value::new(Type::Unknown)));
        };
        if let InitializerAlias::UncheckedFunction(function) = known {
            let name = value
                .symbol()
                .expect("a loaded initializer Var is a symbol");
            if matches!(self.declared_value(name, globals, value.span.start.offset), Some(DeclaredValue::UncheckedFunction(current)) if current == function)
            {
                let result = QualifiedRead::UncheckedFunction(function.clone());
                self.initializer_aliases.insert(qualified, alias);
                return Some(result);
            }
        }
        let mut checker = Checker::new(self, globals, source);
        let mut result = checker.infer(value, &Env::new());
        self.diagnostics.extend(checker.diagnostics);
        if let InitializerAlias::Extern(extern_value) = known {
            result.contract = Some(Arc::new(extern_value.origin.clone()));
        }
        self.initializer_aliases.insert(qualified, alias);
        Some(QualifiedRead::Value(result))
    }

    pub(super) fn check_contract_initializer(
        &mut self,
        value: &Form,
        source: &str,
        globals: &Globals,
    ) -> Option<Value> {
        let Kind::List(items) = &value.kind else {
            return None;
        };
        let [operator, arguments @ ..] = items.as_slice() else {
            return None;
        };
        let qualified = self.loaded_initializer_var(operator)?;
        if qualified.starts_with("clojure.core/")
            || arguments.len() > MAX_INITIALIZER_ARGUMENTS
            || has_evaluated_metadata(value)
        {
            return None;
        }
        let mut qualified_arguments = Vec::new();
        for argument in arguments {
            if !self.known_initializer_argument(argument) {
                qualified_arguments.push((self.loaded_initializer_var(argument)?, argument));
            }
        }
        let contract = globals.initializer_contract(&qualified);
        self.initializer_contracts
            .entry(qualified)
            .or_insert_with(|| contract.cloned());
        let contract = contract?;
        let mut unproved_argument = false;
        for (qualified, argument) in qualified_arguments {
            let alias = globals.initializer_alias(&qualified);
            if matches!(&alias, None | Some(InitializerAlias::UncheckedFunction(_))) {
                self.unproved_initializer_var(argument);
                unproved_argument = true;
            }
            self.initializer_aliases.insert(qualified, alias);
        }
        if unproved_argument {
            return Some(Value::new(Type::Unknown));
        }
        let mut checker = Checker::new(self, globals, source);
        checker.has_declaration_findings = false;
        let mut result = checker.infer(value, &Env::new());
        let unproved = checker.has_unproven_expectation;
        let rejected = checker
            .diagnostics
            .iter()
            .any(|finding| finding.severity == "error");
        self.diagnostics.extend(checker.diagnostics);
        if rejected || unproved {
            return Some(Value::new(Type::Unknown));
        }
        let message = if matches!(result.known, Type::Function(_)) {
            "Load-time effects of this function factory are unchecked"
        } else {
            "Load-time effects of this contracted initializer are unchecked"
        };
        let mut diagnostic = Diagnostic::analysis_gap("PNX9001", operator.span, message);
        diagnostic.contract = Some(contract.origin.as_ref().clone());
        self.diagnostics.push(diagnostic);
        result.contract = Some(contract.origin.clone());
        Some(if result.stops_evaluation() {
            Value::new(Type::Unknown)
        } else {
            result
        })
    }

    fn known_initializer_argument(&self, argument: &Form) -> bool {
        literal(argument)
            || argument.symbol().is_some_and(|symbol| {
                !symbol.contains(['/', '.'])
                    && !self.known_java_class(symbol)
                    && self
                        .literals
                        .contains_key(&format!("{}/{symbol}", self.namespace()))
            })
    }
}
