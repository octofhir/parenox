//! Possible exceptions from the current try body or handler.
use std::sync::Arc;

use super::ExceptionClass;
use crate::checker::Checker;
use crate::types::{Compatibility, Type};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::checker) enum ExceptionMessage {
    Unknown,
    Nil,
    NonNil,
}

impl ExceptionMessage {
    fn join(self, other: Self) -> Self {
        if self == other { self } else { Self::Unknown }
    }

    pub(super) fn result_type(self) -> Type {
        match self {
            Self::Unknown => Type::String.nilable(),
            Self::Nil => Type::Nil,
            Self::NonNil => Type::String,
        }
    }
}

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(in crate::checker) struct ExceptionFacts {
    pub(super) message: ExceptionMessage,
    pub(super) cause: Type,
}

impl ExceptionFacts {
    pub(in crate::checker) fn join(left: Arc<Self>, right: Arc<Self>) -> Arc<Self> {
        if left == right {
            return left;
        }
        Arc::new(Self {
            message: left.message.join(right.message),
            cause: Type::union([left.cause.clone(), right.cause.clone()]),
        })
    }
}

fn joined_facts(
    left: Option<Arc<ExceptionFacts>>,
    right: Option<Arc<ExceptionFacts>>,
) -> Option<Arc<ExceptionFacts>> {
    left.zip(right)
        .map(|(left, right)| ExceptionFacts::join(left, right))
}

#[derive(Clone)]
struct Raised {
    class: ExceptionClass,
    value: Type,
    facts: Option<Arc<ExceptionFacts>>,
}

#[derive(Clone, Default)]
pub(in crate::checker) struct Throws {
    unknown: bool,
    known: Vec<Raised>,
}

impl Throws {
    fn unknown(&mut self) {
        self.unknown = true;
        self.known.clear();
    }

    fn record(&mut self, class: ExceptionClass, ty: Type) {
        self.record_facts(class, ty, None);
    }

    fn record_facts(
        &mut self,
        class: ExceptionClass,
        value: Type,
        facts: Option<Arc<ExceptionFacts>>,
    ) {
        if self.unknown {
            return;
        }
        if let Some(previous) = self
            .known
            .iter_mut()
            .find(|previous| previous.class == class && previous.value == value)
        {
            previous.facts = joined_facts(previous.facts.take(), facts);
            return;
        }
        if self.known.len() >= 32 {
            self.unknown();
        } else {
            self.known.push(Raised {
                class,
                value,
                facts,
            });
        }
    }

    pub(in crate::checker) fn can_throw(&self) -> bool {
        self.unknown || !self.known.is_empty()
    }

    pub(super) fn all_caught_by(&self, handler: &ExceptionClass) -> bool {
        !self.unknown
            && !self.known.is_empty()
            && self
                .known
                .iter()
                .all(|raised| handler.catches(Some(&raised.class)))
    }

    pub(super) fn caught_message(&self, handler: &ExceptionClass) -> Option<ExceptionMessage> {
        if self.unknown {
            return Some(ExceptionMessage::Unknown);
        }
        self.known
            .iter()
            .filter(|raised| handler.catches(Some(&raised.class)))
            .map(|raised| {
                raised
                    .facts
                    .as_ref()
                    .map_or(ExceptionMessage::Unknown, |facts| facts.message)
            })
            .reduce(ExceptionMessage::join)
    }

    pub(in crate::checker) fn extend(&mut self, other: Self) {
        if other.unknown {
            self.unknown();
        } else {
            for raised in other.known {
                self.record_facts(raised.class, raised.value, raised.facts);
            }
        }
    }

    pub(super) fn take_matching(
        &mut self,
        class: Option<&ExceptionClass>,
    ) -> Option<(Type, Option<Arc<ExceptionFacts>>)> {
        if self.unknown {
            let bound = class.map_or(Type::Throwable, ExceptionClass::catch_binding_type);
            if class == Some(&ExceptionClass::Throwable) {
                *self = Self::default();
            }
            return Some((bound, None));
        }
        let Some(class) = class else {
            return self.can_throw().then_some((Type::Throwable, None));
        };
        let mut caught = self
            .known
            .extract_if(.., |raised| class.catches(Some(&raised.class)));
        let first = caught.next()?;
        let mut facts = first.facts;
        let ty = Type::union(std::iter::once(first.value).chain(caught.map(|raised| {
            facts = joined_facts(facts.take(), raised.facts);
            raised.value
        })));
        Some((ty, facts))
    }
}

impl Checker<'_> {
    pub(super) fn record_thrown_value(
        &mut self,
        ty: &Type,
        facts: Option<&Arc<ExceptionFacts>>,
        ordinary_collection: bool,
    ) {
        if self.throws.is_none() {
            return;
        }
        match ty {
            Type::Never => {}
            Type::Nil => self.null_pointer(),
            Type::ExceptionInfo(_) => {
                self.throws.as_mut().unwrap().record_facts(
                    ExceptionClass::ExceptionInfo,
                    ty.clone(),
                    facts.cloned(),
                );
            }
            Type::JvmObject { class, exact: true } if class.contains('.') => {
                match self.exception_class(class) {
                    Ok(class) => {
                        let value = if class == ExceptionClass::ExceptionInfo {
                            class.catch_binding_type()
                        } else {
                            ty.clone()
                        };
                        self.throws.as_mut().unwrap().record(class, value);
                    }
                    Err(Compatibility::Mismatch) => self.class_cast(),
                    Err(_) => self.may_throw(),
                }
            }
            Type::Union(parts) => {
                for part in parts {
                    self.record_thrown_value(part, facts, ordinary_collection);
                }
            }
            Type::Parameter(parameter) if let Some(upper) = &parameter.upper => {
                self.record_thrown_value(upper, facts, ordinary_collection);
            }
            ty if ordinary_collection
                || self.throwable_compatibility(ty) == Compatibility::Mismatch =>
            {
                self.class_cast();
            }
            _ => self.may_throw(),
        }
    }

    pub(in crate::checker) fn assertion_error(&mut self) {
        if let Some(throws) = &mut self.throws {
            throws.record(ExceptionClass::AssertionError, Type::Throwable);
        }
    }

    pub(in crate::checker) fn may_throw(&mut self) {
        if let Some(throws) = &mut self.throws {
            throws.unknown();
        }
    }

    pub(in crate::checker) fn class_cast(&mut self) {
        if let Some(throws) = &mut self.throws {
            throws.record(ExceptionClass::ClassCastException, Type::Throwable);
        }
    }

    pub(in crate::checker) fn null_pointer(&mut self) {
        if let Some(throws) = &mut self.throws {
            throws.record(ExceptionClass::NullPointerException, Type::Throwable);
        }
    }

    pub(in crate::checker) fn negative_array_size(&mut self) {
        if let Some(throws) = &mut self.throws {
            throws.record(ExceptionClass::NegativeArraySizeException, Type::Throwable);
        }
    }

    pub(in crate::checker) fn illegal_argument(&mut self) {
        if let Some(throws) = &mut self.throws {
            throws.record(ExceptionClass::IllegalArgumentException, Type::Throwable);
        }
    }

    pub(in crate::checker) fn index_out_of_bounds(&mut self) {
        if let Some(throws) = &mut self.throws {
            throws.record(ExceptionClass::IndexOutOfBoundsException, Type::Throwable);
        }
    }

    pub(in crate::checker) fn array_index_out_of_bounds(&mut self) {
        if let Some(throws) = &mut self.throws {
            throws.record(
                ExceptionClass::ArrayIndexOutOfBoundsException,
                Type::Throwable,
            );
        }
    }

    pub(in crate::checker) fn array_store(&mut self) {
        if let Some(throws) = &mut self.throws {
            throws.record(ExceptionClass::ArrayStoreException, Type::Throwable);
        }
    }

    pub(in crate::checker) fn arity_error(&mut self) {
        if let Some(throws) = &mut self.throws {
            throws.record(ExceptionClass::ArityException, Type::Throwable);
        }
    }

    pub(in crate::checker) fn arithmetic_exception(&mut self) {
        if let Some(throws) = &mut self.throws {
            throws.record(ExceptionClass::ArithmeticException, Type::Throwable);
        }
    }
}
