//! JVM fixed-precision arithmetic shared by ordinary and prepared calls.
use std::sync::{Arc, OnceLock};

use super::{Checker, Env, Value, nil_part};
use crate::ContractOrigin;
use crate::reader::{Form, Span};
use crate::types::{IntegerClass, IntegerType, Signature, Type};

struct FixedResult {
    ty: Type,
    may_overflow: bool,
}

fn fixed_result(name: &str, args: &[(Value, Span)]) -> Option<FixedResult> {
    let operation = Operation::core(name)?;
    let fixed = Type::Integral(IntegerType::FIXED);
    if !args.iter().all(|(value, _)| value.known.subtype_of(&fixed)) {
        return None;
    }
    let exact = args.iter().map(|(value, _)| value.known.exact_long_value());
    match operation.fold(exact) {
        Some(value) => Some(FixedResult {
            ty: Type::exact_long(value, IntegerClass::IntOrLong),
            may_overflow: false,
        }),
        // Both checked and unchecked compilation keep the fixed class on
        // a normal return. The compile-time flag controls overflow behavior.
        None => Some(FixedResult {
            ty: fixed,
            may_overflow: true,
        }),
    }
}

pub(super) fn is_arithmetic(name: &str) -> bool {
    Operation::core(name).is_some()
}

pub(super) fn is_variadic_arithmetic(name: &str) -> bool {
    matches!(name, "clojure.core/+" | "clojure.core/-" | "clojure.core/*")
}

pub(super) fn is_inlined_arithmetic(name: &str, arity: usize) -> bool {
    match name {
        "clojure.core/+" | "clojure.core/*" => arity >= 2,
        "clojure.core/-" => arity >= 1,
        _ => arity == 2 && integer_comparison(name).is_some(),
    }
}

pub(super) fn arithmetic_value(name: &str) -> Option<Value> {
    static ADD: OnceLock<Value> = OnceLock::new();
    static SUBTRACT: OnceLock<Value> = OnceLock::new();
    static MULTIPLY: OnceLock<Value> = OnceLock::new();
    let (cached, identity) = match name {
        "clojure.core/+" => (&ADD, Some(0)),
        "clojure.core/-" => (&SUBTRACT, None),
        "clojure.core/*" => (&MULTIPLY, Some(1)),
        _ => return None,
    };
    Some(
        cached
            .get_or_init(|| {
                let signature = |args, rest, ret| Signature {
                    args,
                    rest,
                    ret,
                    parameters: None,
                    nil_preserving: false,
                };
                let unary = if identity.is_some() {
                    Type::Number.nilable()
                } else {
                    Type::Number
                };
                let mut signatures = vec![
                    signature(vec![unary.clone()], None, unary),
                    signature(vec![Type::Number; 2], Some(Type::Number), Type::Number),
                ];
                if let Some(identity) = identity {
                    signatures.insert(
                        0,
                        signature(
                            Vec::new(),
                            None,
                            Type::exact_long(identity, IntegerClass::IntOrLong),
                        ),
                    );
                }
                Value {
                    contract: Some(Arc::new(ContractOrigin::builtin(name))),
                    ..Value::new(Type::Function(signatures.into()))
                }
            })
            .clone(),
    )
}

pub(in crate::checker) fn fold_fixed_integers(
    name: &str,
    values: impl ExactSizeIterator<Item = Option<i64>>,
) -> Option<i64> {
    let operation = Operation::core(name)?;
    if matches!(operation, Operation::Increment | Operation::Decrement) && values.len() != 1 {
        return None;
    }
    operation.fold(values)
}

enum Operation {
    Add,
    Subtract,
    Multiply,
    Increment,
    Decrement,
}

impl Operation {
    fn core(name: &str) -> Option<Self> {
        match name {
            "clojure.core/+" => Some(Self::Add),
            "clojure.core/-" => Some(Self::Subtract),
            "clojure.core/*" => Some(Self::Multiply),
            "clojure.core/inc" => Some(Self::Increment),
            "clojure.core/dec" => Some(Self::Decrement),
            _ => None,
        }
    }

    fn fold(self, mut values: impl ExactSizeIterator<Item = Option<i64>>) -> Option<i64> {
        match self {
            Self::Add => values.try_fold(0_i64, |sum, value| sum.checked_add(value?)),
            Self::Multiply => values.try_fold(1_i64, |product, value| product.checked_mul(value?)),
            Self::Subtract => {
                let first = values.next()??;
                if values.len() == 0 {
                    first.checked_neg()
                } else {
                    values.try_fold(first, |difference, value| difference.checked_sub(value?))
                }
            }
            Self::Increment => values.next()??.checked_add(1),
            Self::Decrement => values.next()??.checked_sub(1),
        }
    }
}

pub(super) fn integer_comparison(name: &str) -> Option<fn(i64, i64) -> bool> {
    match name {
        "clojure.core/<" => Some(|left, right| left < right),
        "clojure.core/<=" => Some(|left, right| left <= right),
        "clojure.core/>" => Some(|left, right| left > right),
        "clojure.core/>=" => Some(|left, right| left >= right),
        _ => None,
    }
}

fn fixed_comparison_result(
    left: &Type,
    right: &Type,
    compare: fn(i64, i64) -> bool,
) -> Option<bool> {
    let left_exact = left.exact_long_value();
    let right_exact = right.exact_long_value();
    if let (Some(left), Some(right)) = (left_exact, right_exact) {
        return Some(compare(left, right));
    }
    let bounds = |ty: &Type, exact: Option<i64>| {
        exact.map(|value| (value, value)).or_else(|| {
            let (min, max) = ty.integer_i32_bounds()?;
            Some((i64::from(min), i64::from(max)))
        })
    };
    let (left_min, left_max) = bounds(left, left_exact)?;
    let (right_min, right_max) = bounds(right, right_exact)?;
    // Each supported ordering is monotone in both integer operands.
    let result = compare(left_min, right_max);
    (result == compare(left_max, right_min)).then_some(result)
}

impl Checker<'_> {
    pub(super) fn numeric_arithmetic(&mut self, name: &str, args: &[(Value, Span)]) -> Value {
        if matches!(name, "clojure.core/+" | "clojure.core/*")
            && let [(value, span)] = args
        {
            // The unary functions only cast to java.lang.Number. A JVM cast
            // preserves both the original object and a null reference.
            let expected = Type::Number.nilable();
            if value.known.subtype_of(&expected) {
                return value.clone();
            }
            self.expect(value, &expected, *span, name);
            self.class_cast();
            return Value::new(
                if excludes_number(value) && nil_part(&value.known) == Type::Never {
                    Type::Never
                } else {
                    value
                        .known
                        .known_intersection(&expected)
                        .unwrap_or(expected)
                },
            );
        }
        let [(_, origin), _, remaining @ ..] = args else {
            return self.arithmetic_step(name, args);
        };
        let mut result = self.arithmetic_step(name, &args[..2]);
        for next in remaining {
            if result.stops_evaluation() {
                break;
            }
            result = self.arithmetic_step(name, &[(result, *origin), next.clone()]);
        }
        result
    }

    fn arithmetic_step(&mut self, name: &str, args: &[(Value, Span)]) -> Value {
        for (value, span) in args {
            self.expect(value, &Type::Number, *span, name);
        }
        if args.iter().any(|(value, _)| excludes_number(value)) {
            if args
                .iter()
                .any(|(value, _)| nil_part(&value.known) != Type::Never)
            {
                self.null_pointer();
            }
            if args.iter().all(|(value, _)| value.known != Type::Nil) {
                self.class_cast();
            }
            return Value::new(Type::Never);
        }
        if let Some(result) = fixed_result(name, args) {
            if result.may_overflow {
                self.arithmetic_exception();
            }
            return Value::new(result.ty);
        }
        self.may_throw();
        Value::new(Type::Number)
    }

    pub(super) fn compare_numbers(
        &mut self,
        name: &str,
        compare: fn(i64, i64) -> bool,
        args: &[(Value, Span)],
    ) -> Value {
        let fixed = Type::Integral(IntegerType::FIXED);
        let mut may_short_circuit = false;
        for pair in args.windows(2) {
            if pair.iter().all(|(value, _)| value.known.subtype_of(&fixed)) {
                match fixed_comparison_result(&pair[0].0.known, &pair[1].0.known, compare) {
                    Some(true) => continue,
                    Some(false) => return Value::new(Type::Bool(false)),
                    None => {}
                }
            } else {
                let mut invalid = false;
                for (value, span) in pair {
                    if excludes_number(value) {
                        self.expect(value, &Type::Number, *span, name);
                        invalid = true;
                    }
                }
                if invalid {
                    if pair
                        .iter()
                        .any(|(value, _)| nil_part(&value.known) != Type::Never)
                    {
                        self.null_pointer();
                    }
                    if pair.iter().all(|(value, _)| value.known != Type::Nil) {
                        self.class_cast();
                    }
                    return Value::new(if may_short_circuit {
                        Type::Bool(false)
                    } else {
                        Type::Never
                    });
                }
                self.may_throw();
            }
            may_short_circuit = true;
        }
        Value::new(if may_short_circuit {
            Type::Boolean
        } else {
            Type::Bool(true)
        })
    }

    pub(super) fn direct_numeric_fold(
        &mut self,
        name: &str,
        forms: &[Form],
        span: Span,
        env: &Env,
    ) -> Value {
        let [first, rest @ ..] = forms else {
            return self.builtin(name, &[], span, None);
        };
        let mut result = self.infer(first, env);
        for form in rest {
            // Variadic arithmetic and min/max inline as nested JVM calls.
            // A failed pair prevents evaluation of later operands.
            let next = self.infer_path(form, env, !result.stops_evaluation(), false);
            result = self.builtin(name, &[(result, first.span), (next, form.span)], span, None);
        }
        result
    }

    pub(super) fn extremum(&mut self, name: &str, args: &[(Value, Span)]) -> Value {
        let (first, rest) = args.split_first().expect("min/max arity was checked");
        let mut result = first.clone();
        for next in rest {
            result.0 = self.extremum_pair(name, &result, next);
            if result.0.known == Type::Never {
                break;
            }
        }
        result.0
    }

    pub(super) fn open_extremum(
        &mut self,
        name: &str,
        prefix: &[(Value, Span)],
        element: &Value,
        minimum: usize,
    ) -> Value {
        // Realizing the spread can throw even when every comparison is safe.
        self.may_throw();
        let prefix_result = (!prefix.is_empty()).then(|| self.extremum(name, prefix));
        if let Some(failed) = prefix_result
            .as_ref()
            .filter(|value| value.known == Type::Never)
        {
            return failed.clone();
        }
        // An empty spread can leave any prefix arity. With no prefix, the
        // first spread item can be returned without a numeric comparison.
        let short_result = match &prefix_result {
            Some(value) if minimum == prefix.len() => value.clone(),
            None if minimum <= 1 => element.clone(),
            _ => Value::new(Type::Never),
        };
        let mut operands = prefix_result.iter().chain(std::iter::once(element));
        let multi = if let Some(fixed) = fixed_domain(operands.clone()) {
            fixed
        } else if operands.clone().all(excludes_nan) && operands.any(excludes_number) {
            Type::Never
        } else {
            Type::Number
        };
        Value::new(multi).join(short_result)
    }

    fn extremum_pair(&mut self, name: &str, left: &(Value, Span), right: &(Value, Span)) -> Value {
        let operands = [left, right];
        if let Some(fixed) = fixed_domain(operands.into_iter().map(|(value, _)| value)) {
            let ty = match (
                left.0.known.exact_long_value(),
                right.0.known.exact_long_value(),
            ) {
                (Some(a), Some(b)) if a == b => {
                    Type::union([left.0.known.clone(), right.0.known.clone()])
                }
                (Some(a), Some(b)) if (a < b) == (name == "clojure.core/min") => {
                    left.0.known.clone()
                }
                (Some(_), Some(_)) => right.0.known.clone(),
                _ => fixed,
            };
            return Value::new(ty);
        }

        self.may_throw();
        // The JVM propagates NaN before casting the other operand. Avoid
        // definite type errors while either operand may be non-integral.
        if operands.iter().all(|(value, _)| excludes_nan(value)) {
            let mut invalid = false;
            for (value, span) in operands {
                self.expect(value, &Type::Number, *span, name);
                invalid |= excludes_number(value);
            }
            if invalid {
                return Value::new(Type::Never);
            }
        }
        Value::new(Type::Number)
    }
}

fn fixed_domain<'a>(mut operands: impl Iterator<Item = &'a Value> + Clone) -> Option<Type> {
    let narrow = Type::Integral(IntegerType::FIXED_INT32);
    let fixed = Type::Integral(IntegerType::FIXED);
    if operands
        .clone()
        .all(|value| value.known.subtype_of(&narrow))
    {
        Some(narrow)
    } else {
        operands
            .all(|value| value.known.subtype_of(&fixed))
            .then_some(fixed)
    }
}

fn excludes_nan(value: &Value) -> bool {
    value.literal_container.is_some()
        || value.known.known_intersection(&Type::NonIntegral) == Some(Type::Never)
}

pub(super) fn excludes_number(value: &Value) -> bool {
    value.literal_container.is_some()
        || value.known.known_intersection(&Type::Number) == Some(Type::Never)
}
