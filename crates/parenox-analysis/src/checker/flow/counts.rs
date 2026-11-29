//! Flow through comparisons of a collection's count with an integer literal.
use crate::checker::{Checker, Env, calls::counted_type};
use crate::reader::{Form, Kind, NumericLiteral, classify_number};
use crate::types::{LengthBounds, Type};

#[derive(Clone, Copy)]
enum Comparison {
    Equal,
    Less,
    AtMost,
    Greater,
    AtLeast,
}

struct CountTest<'form> {
    subject: &'form Form,
    comparison: Comparison,
    number: i64,
    negated: bool,
}

impl CountTest<'_> {
    fn refine(&self, ty: &Type, truth: bool) -> Type {
        self.comparison
            .refine(ty, self.number, truth != self.negated)
    }
}

impl Comparison {
    fn accepts(self, min: i64, max: i64, literal: i64, truth: bool) -> bool {
        match (self, truth) {
            (Self::Equal, true) => (min..=max).contains(&literal),
            (Self::Equal, false) => min != literal || max != literal,
            (Self::Less, true) | (Self::AtLeast, false) => min < literal,
            (Self::AtMost, true) | (Self::Greater, false) => min <= literal,
            (Self::Greater, true) | (Self::AtMost, false) => max > literal,
            (Self::AtLeast, true) | (Self::Less, false) => max >= literal,
        }
    }

    fn reversed(self) -> Self {
        match self {
            Self::Equal => Self::Equal,
            Self::Less => Self::Greater,
            Self::AtMost => Self::AtLeast,
            Self::Greater => Self::Less,
            Self::AtLeast => Self::AtMost,
        }
    }

    fn intersect(self, min: i64, max: i64, literal: i64, truth: bool) -> Option<(i64, i64)> {
        if !self.accepts(min, max, literal, truth) {
            return None;
        }
        Some(match (self, truth) {
            (Self::Equal, true) => (literal, literal),
            (Self::Equal, false) if min == literal => (min + 1, max),
            (Self::Equal, false) if max == literal => (min, max - 1),
            (Self::Equal, false) => (min, max),
            (Self::Less, true) | (Self::AtLeast, false) => (min, max.min(literal - 1)),
            (Self::AtMost, true) | (Self::Greater, false) => (min, max.min(literal)),
            (Self::Greater, true) | (Self::AtMost, false) => (min.max(literal + 1), max),
            (Self::AtLeast, true) | (Self::Less, false) => (min.max(literal), max),
        })
    }

    fn refine(self, ty: &Type, literal: i64, truth: bool) -> Type {
        if let Type::Union(parts) = ty {
            return Type::union(parts.iter().map(|part| self.refine(part, literal, truth)));
        }
        let bounds = match ty {
            Type::String => Some((ty, 0, i64::from(i32::MAX))),
            Type::BoundedCollection(collection, bounds) => {
                let counted_kind = matches!(
                    collection.as_ref(),
                    Type::Vector(_) | Type::Map(_) | Type::Set(_) | Type::String
                );
                let maximum = bounds
                    .max
                    .or_else(|| counted_kind.then_some(i32::MAX as usize));
                i64::try_from(bounds.min)
                    .ok()
                    .zip(maximum.and_then(|max| i64::try_from(max).ok()))
                    .filter(|(min, max)| min <= max)
                    .map(|(min, max)| (collection.as_ref(), min, max))
            }
            _ => None,
        };
        if let Some((collection, lower, upper)) = bounds {
            let Some((min, max)) = self.intersect(lower, upper, literal, truth) else {
                return Type::Never;
            };
            if *collection == Type::String && max == 0 {
                return Type::Str(String::new());
            }
            if (min, max) == (lower, upper) {
                return ty.clone();
            }
            return Type::BoundedCollection(
                Box::new(collection.clone()),
                LengthBounds {
                    min: min as usize,
                    max: Some(max as usize),
                },
            );
        }
        if let Some(count) = counted_type(ty).and_then(|count| count.exact_long_value())
            && !self.accepts(count, count, literal, truth)
        {
            return Type::Never;
        }
        ty.clone()
    }
}

impl Checker<'_> {
    pub(super) fn narrow_count_comparison(
        &self,
        head: &Form,
        operation: &str,
        operands: &[Form],
        truth: bool,
        env: &mut Env,
    ) -> bool {
        let Some(test) = head
            .symbol()
            .and_then(|spelling| self.count_test(spelling, operation, operands, env))
        else {
            return false;
        };
        self.narrow_subject(test.subject, env, |ty| test.refine(ty, truth));
        true
    }

    pub(in crate::checker) fn count_comparison_result(
        &self,
        spelling: &str,
        operation: &str,
        operands: &[Form],
        env: &Env,
    ) -> Option<bool> {
        let test = self.count_test(spelling, operation, operands, env)?;
        let known = &env.get(test.subject.symbol()?)?.known;
        [false, true]
            .into_iter()
            .find(|truth| test.refine(known, !truth) == Type::Never)
    }

    fn count_test<'form>(
        &self,
        spelling: &str,
        operation: &str,
        operands: &'form [Form],
        env: &Env,
    ) -> Option<CountTest<'form>> {
        let comparison = match operation {
            "clojure.core/=" | "clojure.core/not=" => Comparison::Equal,
            "clojure.core/<" => Comparison::Less,
            "clojure.core/<=" => Comparison::AtMost,
            "clojure.core/>" => Comparison::Greater,
            "clojure.core/>=" => Comparison::AtLeast,
            _ => return None,
        };
        let [left, right] = operands else {
            return None;
        };
        let (call, literal, comparison) = match (&left.kind, &right.kind) {
            (Kind::List(_), Kind::Number) => (left, right, comparison),
            (Kind::Number, Kind::List(_)) => (right, left, comparison.reversed()),
            _ => return None,
        };
        let Kind::List(items) = &call.kind else {
            return None;
        };
        let [count, subject] = items.as_slice() else {
            return None;
        };
        if !self.model.can_use_standard_core(spelling, self.globals)
            || !count
                .symbol()
                .is_some_and(|name| self.model.can_use_standard_core(name, self.globals))
            || self.unshadowed_operation(count, env).as_deref() != Some("clojure.core/count")
        {
            return None;
        }
        let token = &self.source[literal.span.start.offset..literal.span.end.offset];
        let NumericLiteral::Integer(number) = classify_number(token) else {
            return None;
        };
        Some(CountTest {
            subject,
            comparison,
            number,
            negated: operation == "clojure.core/not=",
        })
    }
}
