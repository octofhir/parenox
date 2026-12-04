//! Explicit exceptional exits and Clojure's structured exception data.
mod classes;
mod effects;
mod handlers;
mod resources;

pub(super) use effects::{ExceptionFacts, ExceptionMessage, Throws};
pub(super) const THROWN_WITH_MSG: &str = "clojure.test/thrown-with-msg?";

use std::collections::BTreeMap;
use std::sync::Arc;

use super::flow::has_closed_scalar_class;
use super::{Checker, Env, LiteralContainer, Value};
use crate::reader::{Form, Span};
use crate::types::{Compatibility, ExtraFields, MapType, Type};
use classes::ExceptionClass;

pub(super) const THROWABLE_DESCRIPTOR: &str = "Ljava/lang/Throwable;";

impl Checker<'_> {
    pub(super) fn throw_form(&mut self, args: &[Form], span: Span, env: &Env) -> Value {
        let [exception] = args else {
            self.error("PNX2554", span, "throw requires one argument");
            return Value::new(Type::Unknown);
        };
        let value = self.infer(exception, env);
        let compatibility = self.throwable_operand(&value);
        self.expect_compatibility(
            &value,
            &Type::Throwable.nilable(),
            exception.span,
            "throw",
            compatibility,
        );
        let facts = match &value.literal_container {
            Some(LiteralContainer::ExceptionInfo(facts)) => Some(facts),
            _ => None,
        };
        self.record_thrown_value(&value.known, facts, ordinary_collection(&value));
        Value::new(Type::Never)
    }

    pub(super) fn ex_info(&mut self, args: &[(Value, Span)]) -> Value {
        let (message, message_span) = &args[0];
        let (data, data_span) = &args[1];
        let message_type = Type::String.nilable();
        let data_type = map(ExtraFields::Open).nilable();
        let cause_type = Type::Throwable.nilable();
        let cause = args
            .get(2)
            .map(|(value, span)| (value, *span, self.throwable_operand(value)));
        if self.throws.is_some()
            && (!message.known.subtype_of(&message_type)
                || !data.known.subtype_of(&data_type)
                || cause.is_some_and(|(_, _, proof)| proof != Compatibility::Proven))
        {
            self.may_throw();
        }
        self.expect(message, &message_type, *message_span, "ex-info message");
        self.expect(data, &data_type, *data_span, "ex-info data");
        let cause = if let Some((cause, span, proof)) = cause {
            self.expect_compatibility(cause, &cause_type, span, "ex-info cause", proof);
            if proof == Compatibility::Proven {
                cause.known.clone()
            } else {
                cause_type
            }
        } else {
            Type::Nil
        };
        let message = if message.known == Type::Nil {
            ExceptionMessage::Nil
        } else if message.known.subtype_of(&Type::String) {
            ExceptionMessage::NonNil
        } else {
            ExceptionMessage::Unknown
        };
        Value {
            literal_container: Some(LiteralContainer::ExceptionInfo(Arc::new(ExceptionFacts {
                message,
                cause,
            }))),
            ..Value::with_notes(
                Type::ExceptionInfo(Box::new(exception_data(&data.known))),
                data.notes.clone(),
            )
        }
    }

    fn throwable_operand(&self, value: &Value) -> Compatibility {
        if ordinary_collection(value) {
            Compatibility::Mismatch
        } else {
            self.throwable_compatibility(&value.known)
        }
    }

    pub(super) fn throwable_compatibility(&self, ty: &Type) -> Compatibility {
        match ty {
            Type::Never | Type::Nil | Type::Throwable | Type::ExceptionInfo(_) => {
                Compatibility::Proven
            }
            Type::Union(parts) => {
                Compatibility::all(parts.iter().map(|part| self.throwable_compatibility(part)))
            }
            Type::Parameter(parameter) => parameter
                .upper
                .as_ref()
                .map_or(Compatibility::Unproven, |upper| {
                    self.throwable_compatibility(upper)
                }),
            Type::JvmObject { class, .. } if ExceptionClass::known_jvm_class(class).is_some() => {
                Compatibility::Proven
            }
            Type::JvmObject { .. } => self.java_reference_argument(ty, THROWABLE_DESCRIPTOR),
            ty if has_closed_scalar_class(ty)
                || ty.subtype_of(&Type::Number)
                || matches!(ty, Type::Uuid | Type::JvmArray(_)) =>
            {
                Compatibility::Mismatch
            }
            _ => Compatibility::Unproven,
        }
    }

    pub(super) fn ex_data(&mut self, value: &Value) -> Value {
        fn unknown_constructor(ty: &Type) -> bool {
            match ty {
                Type::Throwable | Type::Unknown | Type::Parameter(_) => true,
                Type::Union(parts) => parts.iter().any(unknown_constructor),
                _ => false,
            }
        }
        fn data(ty: &Type) -> Type {
            match ty {
                Type::ExceptionInfo(data) => data.as_ref().clone(),
                Type::Throwable | Type::Parameter(_) => map(ExtraFields::Open).nilable(),
                Type::Unknown | Type::Never => ty.clone(),
                Type::Union(parts) => Type::union(parts.iter().map(data)),
                _ => Type::Nil,
            }
        }
        if self.throws.is_some() && unknown_constructor(&value.known) {
            self.may_throw();
        }
        Value::with_notes(data(&value.known), value.notes.clone())
    }

    pub(super) fn ex_message(&mut self, value: &Value) -> Value {
        self.exception_accessor(value, Type::String, |facts| facts.message.result_type())
    }

    pub(super) fn ex_cause(&mut self, value: &Value) -> Value {
        self.exception_accessor(value, Type::Throwable, |facts| facts.cause.clone())
    }

    fn exception_accessor(
        &mut self,
        value: &Value,
        result: Type,
        exact: impl FnOnce(&ExceptionFacts) -> Type,
    ) -> Value {
        if let Some(LiteralContainer::ExceptionInfo(facts)) = &value.literal_container {
            return Value::with_notes(exact(facts), value.notes.clone());
        }
        let ty = if ordinary_collection(value) {
            Type::Nil
        } else {
            self.exception_accessor_type(&value.known, &result)
        };
        if ty != Type::Nil && ty != Type::Never {
            self.may_throw();
        }
        Value::with_notes(ty, value.notes.clone())
    }

    fn exception_accessor_type(&self, ty: &Type, result: &Type) -> Type {
        match ty {
            Type::Never => Type::Never,
            Type::Nil => Type::Nil,
            Type::Union(parts) => Type::union(
                parts
                    .iter()
                    .map(|part| self.exception_accessor_type(part, result)),
            ),
            Type::Parameter(parameter) => parameter.upper.as_ref().map_or_else(
                || result.clone().nilable(),
                |upper| self.exception_accessor_type(upper, result),
            ),
            ty if self.throwable_compatibility(ty) == Compatibility::Mismatch => Type::Nil,
            _ => result.clone().nilable(),
        }
    }
}

fn ordinary_collection(value: &Value) -> bool {
    value
        .literal_container
        .as_ref()
        .is_some_and(|proof| proof.proves_ordinary_collection_class(&value.known))
}

fn map(extra: ExtraFields) -> Type {
    Type::Map(MapType {
        fields: BTreeMap::new(),
        extra,
    })
}

fn exception_data(ty: &Type) -> Type {
    match ty {
        Type::Nil => map(ExtraFields::Closed),
        Type::Union(parts) => Type::union(parts.iter().map(exception_data)),
        other => other.clone(),
    }
}
