use super::{CORE_FORMAT, Checker, Span, Type, Value, WrittenBuiltin, has_closed_scalar_class};
use crate::checker::jvm_primitives::{JvmPrimitive, JvmValueClass};
use crate::reader::{Form, Kind};
use crate::types::{Compatibility, IntegerClass};
use crate::{ContractOrigin, Diagnostic};

#[derive(Clone, Copy)]
enum Field {
    Display,
    Integer(char),
    Floating,
}

// Recognize the whole template before assigning any arguments. An unsupported
// specifier (e.g. explicit argument indexing) can change later field positions.
fn fields(mut remaining: &str) -> Option<Vec<Field>> {
    let mut fields = Vec::new();
    while let Some((_, tail)) = remaining.split_once('%') {
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        let (width, mut tail) = tail.split_at(digits);
        let mut precision = false;
        if let Some(after_dot) = tail.strip_prefix('.') {
            let digits = after_dot.bytes().take_while(u8::is_ascii_digit).count();
            let (places, rest) = after_dot.split_at(digits);
            places.parse::<i32>().ok()?;
            precision = true;
            tail = rest;
        }
        let mut tail = tail.chars();
        let specifier = tail.next()?;
        if precision && specifier != 'f' {
            return None;
        }
        match specifier {
            '%' | 'n' if width.is_empty() => {}
            's' | 'd' | 'x' | 'X' | 'f' => {
                if !width.is_empty() {
                    let width = match width.strip_prefix('0') {
                        Some(_) if specifier == 's' => return None,
                        Some(width) => width,
                        None => width,
                    };
                    // A second zero repeats the flag; zero alone needs a width.
                    if width.starts_with('0') || width.parse::<i32>().is_err() {
                        return None;
                    }
                }
                fields.push(match specifier {
                    's' => Field::Display,
                    'f' => Field::Floating,
                    _ => Field::Integer(specifier),
                });
            }
            _ => return None,
        }
        remaining = tail.as_str();
    }
    Some(fields)
}

fn cannot_be_string(ty: &Type) -> bool {
    match ty {
        Type::String | Type::Str(_) => false,
        Type::Union(parts) => parts.iter().all(cannot_be_string),
        ty => has_closed_scalar_class(ty),
    }
}

fn integer_compatibility(ty: &Type) -> Compatibility {
    match ty {
        Type::Nil | Type::Integer(_) => Compatibility::Proven,
        Type::Integral(integer) => match integer.class {
            IntegerClass::Fixed | IntegerClass::IntOrLong => Compatibility::Proven,
            IntegerClass::BigInt => Compatibility::Mismatch,
            IntegerClass::Any | IntegerClass::Arbitrary => Compatibility::Unproven,
        },
        Type::JvmObject { class, .. }
            if matches!(
                class.as_ref(),
                "java.lang.Byte"
                    | "java.lang.Short"
                    | "java.lang.Integer"
                    | "java.lang.Long"
                    | "java.math.BigInteger"
            ) =>
        {
            Compatibility::Proven
        }
        Type::Union(parts) => uniform_compatibility(parts, integer_compatibility),
        ty if has_closed_scalar_class(ty) => Compatibility::Mismatch,
        _ => Compatibility::Unproven,
    }
}

fn floating_compatibility(ty: &Type) -> Compatibility {
    match ty {
        Type::Nil => Compatibility::Proven,
        Type::NonIntegral => Compatibility::Unproven,
        Type::Integer(_) | Type::Integral(_) => Compatibility::Mismatch,
        Type::JvmObject { class, .. }
            if matches!(
                class.as_ref(),
                "java.lang.Float" | "java.lang.Double" | "java.math.BigDecimal"
            ) =>
        {
            Compatibility::Proven
        }
        Type::Union(parts) => uniform_compatibility(parts, floating_compatibility),
        ty if has_closed_scalar_class(ty) => Compatibility::Mismatch,
        _ => Compatibility::Unproven,
    }
}

fn uniform_compatibility(parts: &[Type], check: fn(&Type) -> Compatibility) -> Compatibility {
    let mut checks = parts.iter().map(check);
    match checks.next() {
        Some(first) if checks.all(|check| check == first) => first,
        _ => Compatibility::Unproven,
    }
}

impl Checker<'_> {
    pub(super) fn format_string(
        &mut self,
        args: &[(Value, Span)],
        written: Option<WrittenBuiltin<'_>>,
    ) -> Value {
        if !self.path_reachable {
            return Value::new(Type::Never);
        }
        let (template, span) = &args[0];
        let Type::Str(template) = &template.known else {
            if cannot_be_string(&template.known) {
                self.expect(
                    template,
                    &Type::String,
                    *span,
                    "clojure.core/format template",
                );
                return Value::new(Type::Never);
            }
            self.format_gap(
                *span,
                "Cannot verify a non-constant clojure.core/format template",
            );
            return Value::new(Type::String);
        };
        let Some(fields) = fields(template) else {
            self.format_gap(
                *span,
                "clojure.core/format template has an unchecked specifier",
            );
            return Value::new(Type::String);
        };
        if fields.len() > args.len() - 1 {
            self.error(
                "PNX2554",
                *span,
                format!(
                    "clojure.core/format template requires {} formatting arguments, got {}",
                    fields.len(),
                    args.len() - 1
                ),
            );
            return Value::new(Type::Never);
        }
        for (index, (field, (argument, span))) in fields.into_iter().zip(&args[1..]).enumerate() {
            let (conversion, expected, compatibility) = match field {
                Field::Display => continue,
                Field::Integer(conversion) => (
                    conversion,
                    "JVM fixed-width integer, java.math.BigInteger, or nil",
                    integer_compatibility(&argument.known),
                ),
                Field::Floating => (
                    'f',
                    "JVM Float, Double, BigDecimal, or nil",
                    self.floating_operand_compatibility(&argument.known, written, index + 1),
                ),
            };
            if compatibility == Compatibility::Proven {
                continue;
            }
            let context = format!(
                "Formatting argument {} of clojure.core/format (%{conversion})",
                index + 1
            );
            if compatibility == Compatibility::Mismatch {
                let mut diagnostic = Diagnostic::type_mismatch(
                    *span,
                    &context,
                    expected.into(),
                    argument.known.to_string(),
                );
                diagnostic.notes = argument.notes.clone();
                self.diagnostics.push(diagnostic);
                return Value::new(Type::Never);
            }
            self.format_gap(*span, format!("{context}: cannot verify {expected}"));
        }
        Value::new(Type::String)
    }

    fn floating_operand_compatibility(
        &self,
        argument: &Type,
        written: Option<WrittenBuiltin<'_>>,
        index: usize,
    ) -> Compatibility {
        let compatibility = floating_compatibility(argument);
        if compatibility != Compatibility::Unproven {
            return compatibility;
        }
        let Some(call) = written else {
            return compatibility;
        };
        let Some(operand) = call.operands.get(index).map(Form::without_metadata) else {
            return compatibility;
        };
        if matches!(
            self.compiler_value_class(operand, call.env),
            JvmValueClass::Primitive(JvmPrimitive::Float | JvmPrimitive::Double)
        ) {
            return Compatibility::Proven;
        }
        // The language's non-integral Number type also includes Clojure
        // ratios. A direct token lets us distinguish the JVM classes.
        if matches!(operand.kind, Kind::Number)
            && let Some(token) = self
                .source
                .get(operand.span.start.offset..operand.span.end.offset)
        {
            if token.ends_with('M') {
                return Compatibility::Proven;
            }
            if token.contains('/') {
                return Compatibility::Mismatch;
            }
        }
        compatibility
    }

    fn format_gap(&mut self, span: Span, message: impl Into<String>) {
        let mut diagnostic = Diagnostic::analysis_gap("PNX9001", span, message);
        diagnostic.contract = Some(ContractOrigin::builtin(CORE_FORMAT));
        self.diagnostics.push(diagnostic);
    }
}
