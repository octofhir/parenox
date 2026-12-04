//! Narrow locals and map fields through standard JVM class tests.
use super::{Checker, Env, Type, narrow_by_type, nil_part};
use crate::checker::exceptions::THROWABLE_DESCRIPTOR;
use crate::reader::Form;

impl Checker<'_> {
    pub(super) fn narrow_instance_test(
        &self,
        class: &Form,
        object: &Form,
        truth: bool,
        env: &mut Env,
    ) {
        let Some(class) = self.literal_instance_class(class, env) else {
            return;
        };
        let (wanted, descriptor) = match class {
            "java.lang.String" => (Type::String, "Ljava/lang/String;"),
            "java.lang.Character" => (Type::Character, "Ljava/lang/Character;"),
            "java.lang.Boolean" => (Type::Boolean, "Ljava/lang/Boolean;"),
            "java.lang.Class" => (Type::JvmClass, "Ljava/lang/Class;"),
            "java.lang.Number" => (Type::Number, "Ljava/lang/Number;"),
            "java.lang.Throwable" => (Type::Throwable, THROWABLE_DESCRIPTOR),
            "java.lang.Object" => {
                self.narrow_subject(object, env, |ty| {
                    if truth {
                        ty.without_nil()
                    } else {
                        nil_part(ty)
                    }
                });
                return;
            }
            _ => return,
        };
        self.narrow_subject(object, env, |ty| {
            self.refine_instance_type(ty, &wanted, descriptor, truth)
        });
    }

    fn refine_instance_type(
        &self,
        ty: &Type,
        wanted: &Type,
        descriptor: &str,
        truth: bool,
    ) -> Type {
        match ty {
            Type::Union(parts) => Type::union(
                parts
                    .iter()
                    .map(|part| self.refine_instance_type(part, wanted, descriptor, truth)),
            ),
            Type::Parameter(parameter) => {
                // Keep a generic binding's identity unless its bound proves
                // that this branch is impossible for every specialization.
                if parameter.upper.as_ref().is_some_and(|bound| {
                    self.refine_instance_type(bound, wanted, descriptor, truth) == Type::Never
                }) {
                    Type::Never
                } else {
                    ty.clone()
                }
            }
            ty if *wanted == Type::Throwable => match self.instance_result(ty, Some(descriptor)) {
                Type::Never => Type::Never,
                Type::Bool(result) if result != truth => Type::Never,
                Type::Bool(_) => ty.clone(),
                _ if truth => Type::Throwable,
                _ => ty.clone(),
            },
            Type::JvmObject { .. } => {
                // A nominal upper bound can contain this class even when
                // its assignability metadata is incomplete.
                if self.instance_result(ty, Some(descriptor)) == Type::Bool(!truth) {
                    Type::Never
                } else if truth {
                    wanted.clone()
                } else {
                    ty.clone()
                }
            }
            _ => narrow_by_type(ty, wanted, truth),
        }
    }
}
