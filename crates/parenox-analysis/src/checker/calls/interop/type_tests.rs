//! Runtime Class checks for the stock clojure.core/instance? function.
use super::{Checker, Env, Form, Span, Type, Value};
use crate::checker::exceptions::THROWABLE_DESCRIPTOR;
use crate::checker::nil_part;
use crate::types::Compatibility;

const CLASS_DESCRIPTOR: &str = "Ljava/lang/Class;";

impl Checker<'_> {
    pub(in crate::checker::calls) fn instance_of(
        &mut self,
        (class, span): &(Value, Span),
        object: &Value,
        operand: Option<(&Form, &Env)>,
    ) -> Value {
        if class.stops_evaluation() || object.stops_evaluation() {
            return Value::new(Type::Never);
        }
        let context = crate::checker::calls::CORE_INSTANCE;
        let compatibility = self.class_argument_compatibility(&class.known);
        if compatibility != Compatibility::Proven {
            if compatibility == Compatibility::Mismatch {
                self.expect(class, &Type::JvmClass, *span, context);
            } else {
                self.unproven_expectation(class, &Type::JvmClass, *span, context);
            }
            if nil_part(&class.known) != Type::Never {
                self.null_pointer();
            }
            let nonnil = class.known.without_nil();
            if self.class_argument_compatibility(&nonnil) != Compatibility::Proven {
                self.class_cast();
            }
            if !self.may_be_class(&nonnil) {
                return Value::new(Type::Never);
            }
        }

        let descriptor = operand
            .and_then(|(form, env)| self.literal_instance_class(form, env))
            .map(|class| format!("L{};", class.replace('.', "/")));
        Value::new(self.instance_result(&object.known, descriptor.as_deref()))
    }

    pub(in crate::checker) fn literal_instance_class<'a>(
        &'a self,
        operand: &'a Form,
        env: &Env,
    ) -> Option<&'a str> {
        let name = operand.symbol()?;
        if env.contains_key(name)
            || !self.model.shipped_java_class(name)
            || self.model.runtime_alias_gap(name).is_some()
            || self
                .model
                .declared_value(name, self.globals, operand.span.start.offset)
                .is_some()
        {
            return None;
        }
        self.model.java_hint_class(name)
    }

    fn class_argument_compatibility(&self, ty: &Type) -> Compatibility {
        match ty {
            Type::JvmObject { .. } => self.java_reference_argument(ty, CLASS_DESCRIPTOR),
            Type::Parameter(parameter) if let Some(upper) = &parameter.upper => {
                self.class_argument_compatibility(upper)
            }
            Type::Union(parts) => Compatibility::all(
                parts
                    .iter()
                    .map(|part| self.class_argument_compatibility(part)),
            ),
            _ => ty.compatibility(&Type::JvmClass),
        }
    }

    fn may_be_class(&self, ty: &Type) -> bool {
        match ty {
            Type::Never | Type::Nil => false,
            Type::Union(parts) => parts.iter().any(|part| self.may_be_class(part)),
            Type::Parameter(parameter) => parameter
                .upper
                .as_ref()
                .is_none_or(|upper| self.may_be_class(upper)),
            _ => self.class_argument_compatibility(ty) != Compatibility::Mismatch,
        }
    }

    pub(in crate::checker) fn instance_result(&self, ty: &Type, descriptor: Option<&str>) -> Type {
        match ty {
            Type::Never => Type::Never,
            Type::Nil => Type::Bool(false),
            Type::Union(parts) => Type::union(
                parts
                    .iter()
                    .map(|part| self.instance_result(part, descriptor)),
            ),
            ty if descriptor == Some("Ljava/lang/Object;") && nil_part(ty) == Type::Never => {
                Type::Bool(true)
            }
            ty if descriptor == Some(THROWABLE_DESCRIPTOR) => {
                match self.throwable_compatibility(ty) {
                    Compatibility::Proven => Type::Bool(true),
                    Compatibility::Mismatch => Type::Bool(false),
                    Compatibility::Unproven => Type::Boolean,
                }
            }
            _ => match descriptor.map(|descriptor| self.java_reference_argument(ty, descriptor)) {
                Some(Compatibility::Proven) => Type::Bool(true),
                Some(Compatibility::Mismatch) => Type::Bool(false),
                _ => Type::Boolean,
            },
        }
    }
}
