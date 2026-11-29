use std::fmt;

use super::Type;
use parenox_frontend::reader::{
    Form, IntegerLiteralClass, Kind, NumericLiteral, classify_number_with_class,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IntegerClass {
    Any,
    /// Byte, Short, Integer or Long.
    Fixed,
    /// The fixed-precision classes accepted as associative indices on the JVM.
    IntOrLong,
    Arbitrary,
    /// The final Clojure BigInt class produced by the reader.
    BigInt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum IntegerRange {
    Any,
    Int32,
    /// The range guaranteed by java.lang.Integer.valueOf.
    IntCache,
    Exact(i32),
    /// Both endpoints are included and fit a JVM int.
    Interval(i32, i32),
    /// An exact signed long outside the int range.
    ExactLong(i64),
    /// Fits a signed long, but outside the int range.
    OutsideInt32,
    OutsideInt64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct IntegerType {
    pub class: IntegerClass,
    pub range: IntegerRange,
}

impl IntegerType {
    pub const ANY: Self = Self {
        class: IntegerClass::Any,
        range: IntegerRange::Any,
    };
    pub const FIXED: Self = Self {
        class: IntegerClass::Fixed,
        range: IntegerRange::Any,
    };
    pub const INT32: Self = Self {
        class: IntegerClass::Any,
        range: IntegerRange::Int32,
    };
    pub const FIXED_INT32: Self = Self {
        class: IntegerClass::Fixed,
        range: IntegerRange::Int32,
    };
    pub const OUTSIDE_INT64: Self = Self {
        class: IntegerClass::Arbitrary,
        range: IntegerRange::OutsideInt64,
    };

    pub(super) fn intersection(self, other: Self) -> Option<Self> {
        let class = match (self.class, other.class) {
            (IntegerClass::Any, class) | (class, IntegerClass::Any) => class,
            (IntegerClass::Fixed, IntegerClass::IntOrLong)
            | (IntegerClass::IntOrLong, IntegerClass::Fixed) => IntegerClass::IntOrLong,
            (IntegerClass::Arbitrary, IntegerClass::BigInt)
            | (IntegerClass::BigInt, IntegerClass::Arbitrary) => IntegerClass::BigInt,
            (a, b) if a == b => a,
            _ => return None,
        };
        let range = self.range.intersection(other.range)?;
        Some(Self { class, range })
    }

    pub fn without_value(self) -> Self {
        match self.range {
            IntegerRange::Exact(value) => Self {
                range: IntegerRange::for_int(value),
                ..self
            },
            IntegerRange::ExactLong(_) => Self {
                range: IntegerRange::OutsideInt32,
                ..self
            },
            _ => self,
        }
    }
}

impl IntegerRange {
    pub(super) fn intersection(self, other: Self) -> Option<Self> {
        match (self, other) {
            (Self::Any, range) | (range, Self::Any) => Some(range),
            (a, b) if a == b => Some(a),
            (Self::OutsideInt32, exact @ Self::ExactLong(_))
            | (exact @ Self::ExactLong(_), Self::OutsideInt32) => Some(exact),
            (left, right) => {
                let (left_min, left_max) = left.i32_bounds()?;
                let (right_min, right_max) = right.i32_bounds()?;
                Self::from_i32_bounds(left_min.max(right_min), left_max.min(right_max))
            }
        }
    }

    fn i32_bounds(self) -> Option<(i32, i32)> {
        Some(match self {
            Self::Int32 => (i32::MIN, i32::MAX),
            Self::IntCache => (i32::from(i8::MIN), i32::from(i8::MAX)),
            Self::Exact(value) => (value, value),
            Self::Interval(min, max) => (min, max),
            _ => return None,
        })
    }

    fn from_i32_bounds(min: i32, max: i32) -> Option<Self> {
        Some(match (min, max) {
            (min, max) if min > max => return None,
            (min, max) if min == max => Self::Exact(min),
            (i32::MIN, i32::MAX) => Self::Int32,
            (-128, 127) => Self::IntCache,
            (min, max) => Self::Interval(min, max),
        })
    }

    fn for_int(value: i32) -> Self {
        if i8::try_from(value).is_ok() {
            Self::IntCache
        } else {
            Self::Int32
        }
    }
}

impl fmt::Display for IntegerType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let class = match self.class {
            IntegerClass::Any => "Integer",
            IntegerClass::Fixed | IntegerClass::IntOrLong => "JVM fixed-precision integer",
            IntegerClass::Arbitrary | IntegerClass::BigInt => "Arbitrary-precision integer",
        };
        match self.range {
            IntegerRange::Any => f.write_str(class),
            IntegerRange::Interval(min, max) => write!(f, "{class} in {min}..={max}"),
            IntegerRange::Int32 | IntegerRange::IntCache if self.class == IntegerClass::Any => {
                f.write_str("Int32")
            }
            IntegerRange::Int32 | IntegerRange::IntCache => {
                write!(f, "{class} in the JVM int range")
            }
            IntegerRange::Exact(value) if self.class == IntegerClass::Fixed => {
                write!(f, "{value}")
            }
            IntegerRange::Exact(value) => write!(f, "{class} with value {value}"),
            IntegerRange::ExactLong(value) => write!(f, "{class} with value {value}"),
            IntegerRange::OutsideInt32 => write!(f, "{class} outside the JVM int range"),
            IntegerRange::OutsideInt64 => write!(f, "{class} outside the JVM long range"),
        }
    }
}

impl Type {
    /// Fixed-precision integers in a half-open interval within the JVM int domain.
    pub fn fixed_int_range(start: i64, end: i64) -> Option<Self> {
        let min = i32::try_from(start).ok()?;
        if start >= end {
            return Some(Self::Never);
        }
        let max = i32::try_from(end - 1).ok()?;
        IntegerRange::from_i32_bounds(min, max).map(|range| {
            Self::Integral(IntegerType {
                class: IntegerClass::Fixed,
                range,
            })
        })
    }

    pub fn integer_i32_bounds(&self) -> Option<(i32, i32)> {
        match self {
            Self::Parameter(parameter) => parameter.upper.as_ref()?.integer_i32_bounds(),
            _ => self.integer_type()?.range.i32_bounds(),
        }
    }

    /// An integral reader literal, including nondecimal notation.
    pub fn written_long(form: &Form, source: &str) -> Option<i64> {
        let form = form.without_metadata();
        if !matches!(form.kind, Kind::Number) {
            return None;
        }
        Self::from_numeric_token(&source[form.span.start.offset..form.span.end.offset])
            .exact_long_value()
    }

    pub fn exact_integer(value: i32, class: IntegerClass) -> Self {
        if class == IntegerClass::IntOrLong {
            Self::Integer(value)
        } else {
            Self::Integral(IntegerType {
                class,
                range: IntegerRange::Exact(value),
            })
        }
    }

    /// Keep exact values in the ordinary int representation when they fit.
    pub fn exact_long(value: i64, class: IntegerClass) -> Self {
        match i32::try_from(value) {
            Ok(value) => Self::exact_integer(value, class),
            Err(_) => Self::Integral(IntegerType {
                class,
                range: IntegerRange::ExactLong(value),
            }),
        }
    }

    pub fn integer_literal(form: &Form, source: &str) -> Option<Self> {
        let form = form.without_metadata();
        if !matches!(form.kind, Kind::Number) {
            return None;
        }
        let ty = Self::from_numeric_token(&source[form.span.start.offset..form.span.end.offset]);
        matches!(ty, Self::Integer(_)).then_some(ty)
    }

    /// Extract a canonical base-ten literal in the JVM signed long range.
    pub fn decimal_long_literal(form: &Form, source: &str) -> Option<i64> {
        let form = form.without_metadata();
        if !matches!(form.kind, Kind::Number) {
            return None;
        }
        let token = &source[form.span.start.offset..form.span.end.offset];
        token
            .parse::<i64>()
            .ok()
            .filter(|value| value.to_string() == token)
    }

    pub fn from_numeric_token(token: &str) -> Self {
        match classify_number_with_class(token) {
            (NumericLiteral::Integer(value), Some(class)) => {
                let class = match class {
                    IntegerLiteralClass::Long => IntegerClass::IntOrLong,
                    IntegerLiteralClass::BigInt => IntegerClass::BigInt,
                };
                let Ok(narrow) = i32::try_from(value) else {
                    return Self::Integral(IntegerType {
                        class,
                        range: IntegerRange::ExactLong(value),
                    });
                };
                let digits = token.strip_prefix(['+', '-']).unwrap_or(token);
                // Keep the existing exact decimal index model.
                if class == IntegerClass::IntOrLong
                    && (digits.len() == 1 || !digits.starts_with('0'))
                    && digits.bytes().all(|byte| byte.is_ascii_digit())
                {
                    Self::Integer(narrow)
                } else {
                    Self::Integral(IntegerType {
                        class,
                        range: IntegerRange::Exact(narrow),
                    })
                }
            }
            (NumericLiteral::IntegerOutsideI64, Some(IntegerLiteralClass::BigInt)) => {
                Self::Integral(IntegerType {
                    class: IntegerClass::BigInt,
                    range: IntegerRange::OutsideInt64,
                })
            }
            (NumericLiteral::IntegerOutsideI64, _) => Self::Integral(IntegerType::OUTSIDE_INT64),
            (NumericLiteral::NonInteger, _) => Self::NonIntegral,
            _ => Self::Number,
        }
    }

    pub(super) fn integer_type(&self) -> Option<IntegerType> {
        match self {
            Self::Integer(value) => Some(IntegerType {
                class: IntegerClass::IntOrLong,
                range: IntegerRange::Exact(*value),
            }),
            Self::Integral(ty) => Some(*ty),
            _ => None,
        }
    }

    pub fn fits_integer_cache(&self) -> bool {
        self.integer_type()
            .is_some_and(|ty| ty.without_value().range == IntegerRange::IntCache)
    }

    pub fn exact_integer_value(&self) -> Option<i32> {
        match self.integer_type()?.range {
            IntegerRange::Exact(value) => Some(value),
            _ => None,
        }
    }

    pub fn exact_long_value(&self) -> Option<i64> {
        match self.integer_type()?.range {
            IntegerRange::Exact(value) => Some(i64::from(value)),
            IntegerRange::ExactLong(value) => Some(value),
            _ => None,
        }
    }

    pub fn has_stable_integer_conversion(&self) -> bool {
        match self {
            Self::Union(parts) => parts.iter().all(Self::has_stable_integer_conversion),
            Self::Parameter(parameter) => parameter
                .upper
                .as_ref()
                .is_some_and(Self::has_stable_integer_conversion),
            ty => ty.integer_type().is_some_and(|integer| {
                // BigInteger is subclassable and can override intValue and longValue.
                matches!(
                    integer.class,
                    IntegerClass::Fixed | IntegerClass::IntOrLong | IntegerClass::BigInt
                )
            }),
        }
    }

    pub fn integer_intersection(&self, other: &Self) -> Option<Self> {
        let intersection = self.integer_type()?.intersection(other.integer_type()?);
        Some(match intersection {
            None => Self::Never,
            Some(IntegerType {
                class,
                range: IntegerRange::Exact(value),
            }) => Self::exact_integer(value, class),
            Some(ty) => Self::Integral(ty),
        })
    }

    pub fn is_arbitrary_integer(&self) -> bool {
        self.integer_type()
            .is_some_and(|ty| matches!(ty.class, IntegerClass::Arbitrary | IntegerClass::BigInt))
    }
}
