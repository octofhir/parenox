//! Compiler classes of ordinary compound expressions, separate from flow joins.
use std::sync::Arc;

use super::{
    Checker, Env, Form, JvmResult, Kind, Span, Type, Value, descriptor_result, parameter_tags,
};
use crate::checker::jvm_primitives::JvmValueClass;

impl Checker<'_> {
    #[inline(never)]
    pub(in crate::checker) fn jvm_body_result(
        &mut self,
        forms: &[Form],
        span: Span,
        env: &Env,
        tail: bool,
    ) -> Value {
        let mut value = self.body(forms, env, tail);
        if let Some(last) = forms.last()
            && let Some(descriptor) = self.unhinted_jvm_descriptor(last, &value, env)
        {
            value.jvm_result = Some(JvmResult::new(descriptor, span));
        }
        value
    }

    #[inline(never)]
    pub(in crate::checker) fn jvm_if_result(
        &self,
        yes: &Form,
        no: Option<&Form>,
        span: Span,
        env: &Env,
        branches: [Value; 2],
    ) -> Value {
        let [then_value, else_value] = &branches;
        // The JVM analyzes both arms, including the unreachable arm. A
        // missing witness is not evidence that the branch has the other type.
        let then_descriptor = self.jvm_branch_descriptor(yes, then_value, env);
        let else_descriptor = no.and_then(|form| self.jvm_branch_descriptor(form, else_value, env));
        let descriptor = match (then_descriptor, else_descriptor) {
            (Some(left), Some(right)) => descriptor_result(&left)
                .is_some_and(|class| descriptor_result(&right) == Some(class))
                .then_some(left),
            (Some(raw), None) => Some(raw).filter(|raw| self.agrees_with_jvm_branch(raw, no, env)),
            (None, Some(raw)) => {
                Some(raw).filter(|raw| self.agrees_with_jvm_branch(raw, Some(yes), env))
            }
            (None, None) => None,
        };
        let mut value = Value::union_branches(branches);
        if let Some(descriptor) = descriptor {
            value.jvm_result = Some(JvmResult::new(descriptor, span));
        }
        value
    }

    fn unhinted_jvm_descriptor(&self, form: &Form, value: &Value, env: &Env) -> Option<Arc<str>> {
        if form.metadata(":tag").is_some() {
            return None;
        }
        self.java_binding_descriptor(form, value, env)
    }

    fn agrees_with_jvm_branch(&self, raw: &str, form: Option<&Form>, env: &Env) -> bool {
        let Some(expected) = descriptor_result(raw) else {
            return false;
        };
        let Some(form) = form else {
            return expected.starts_with(['[', 'L']);
        };
        if form.metadata(":tag").is_some() {
            return false;
        }
        match &form.without_metadata().kind {
            Kind::Nil => expected.starts_with(['[', 'L']),
            Kind::String(_) | Kind::Utf16String(_) => expected == "Ljava/lang/String;",
            Kind::Bool(_) => expected == "Ljava/lang/Boolean;",
            Kind::Character(_) => expected == "Ljava/lang/Character;",
            Kind::Number | Kind::SymbolicNumber(_) => self.same_jvm_primitive(form, expected, env),
            Kind::List(items) if let [head, _] = items.as_slice() => {
                // Only an ordinary stock cast has a fixed primitive class
                // without further inference of its argument or body.
                match self.standard_core_name(head, env).as_deref() {
                    Some("clojure.core/boolean") => expected == "Z",
                    Some(
                        "clojure.core/byte"
                        | "clojure.core/short"
                        | "clojure.core/char"
                        | "clojure.core/int"
                        | "clojure.core/long"
                        | "clojure.core/float"
                        | "clojure.core/double",
                    ) => self.same_jvm_primitive(form, expected, env),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn same_jvm_primitive(&self, form: &Form, expected: &str, env: &Env) -> bool {
        matches!(self.compiler_value_class(form, env),
            JvmValueClass::Primitive(primitive)
                if super::overload::primitive_descriptor(primitive.name()) == Some(expected))
    }

    fn jvm_branch_descriptor(&self, form: &Form, value: &Value, env: &Env) -> Option<Arc<str>> {
        self.unhinted_jvm_descriptor(form, value, env)
            .or_else(|| self.dead_static_descriptor(form, value, env))
    }

    fn dead_static_descriptor(&self, form: &Form, value: &Value, env: &Env) -> Option<Arc<str>> {
        if value.known != Type::Never
            || self.partial_scope.is_some()
            || form.metadata(":tag").is_some()
        {
            return None;
        }
        let Kind::List(items) = &form.without_metadata().kind else {
            return None;
        };
        let (operator, arguments) = items.split_first()?;
        let symbol = operator.symbol()?;
        let (qualifier, name) = symbol.rsplit_once('/')?;
        if name.starts_with('.')
            || name == "new"
            || parameter_tags(operator).is_some()
            || env.contains_key(symbol)
            || !self.model.known_java_member(symbol, self.globals)
            || self
                .model
                .declared_value(symbol, self.globals, operator.span.start.offset)
                .is_some()
        {
            return None;
        }
        let class = self.model.java_hint_class(qualifier)?;
        let surface = self.globals.java.as_ref()?.surface(class, false)?;
        if !surface.complete {
            return None;
        }
        // The JVM selects a sole same-arity static candidate without using
        // runtime type facts. Do not retry inference or pick among overloads.
        let [method] = surface
            .methods
            .get(name)?
            .by_arity
            .get(&arguments.len())?
            .as_slice()
        else {
            return None;
        };
        let (_, result) = method.method_types()?;
        (method.declared_in_public_class
            && result != "V"
            && descriptor_result(&method.descriptor) == Some(result))
        .then(|| method.descriptor.clone())
    }
}
