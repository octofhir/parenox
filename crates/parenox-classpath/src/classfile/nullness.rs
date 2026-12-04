//! Explicit nullness annotations on outer JVM member types.
use std::collections::BTreeMap;
use std::sync::Arc;

use super::{Input, Pool};

const MAX_ELEMENT_NESTING: u8 = 24;

#[derive(Default)]
struct Nullness {
    nonnull: bool,
    nullable_or_unknown: bool,
}

impl Nullness {
    fn merge(&mut self, other: Self) {
        self.nonnull |= other.nonnull;
        self.nullable_or_unknown |= other.nullable_or_unknown;
    }

    fn is_nonnull(&self) -> bool {
        self.nonnull && !self.nullable_or_unknown
    }
}

#[derive(Default)]
pub(super) struct MemberNullness {
    result: Nullness,
    parameters: BTreeMap<u8, Nullness>,
    pub(super) unchecked_parameters: bool,
}

impl MemberNullness {
    pub(super) fn merge(&mut self, other: Self) {
        self.result.merge(other.result);
        self.unchecked_parameters |= other.unchecked_parameters;
        for (index, nullness) in other.parameters {
            self.parameters.entry(index).or_default().merge(nullness);
        }
    }

    pub(super) fn nonnull_result(&self) -> bool {
        self.result.is_nonnull()
    }

    pub(super) fn nonnull_parameters(self) -> Option<Arc<[u8]>> {
        let indices: Vec<_> = self
            .parameters
            .into_iter()
            .filter_map(|(index, nullness)| nullness.is_nonnull().then_some(index))
            .collect();
        (!indices.is_empty()).then(|| indices.into())
    }

    pub(super) fn discard_parameter_positions(&mut self) {
        self.unchecked_parameters |= self.parameters.values().any(Nullness::is_nonnull);
        self.parameters.clear();
    }

    fn record(&mut self, target: Target, descriptor: &[u8], type_use: bool) {
        let nonnull = match descriptor {
            b"Lorg/jetbrains/annotations/NotNull;" => true,
            b"Lorg/jetbrains/annotations/Nullable;"
            | b"Lorg/jetbrains/annotations/UnknownNullability;" => false,
            b"Lorg/jspecify/annotations/NonNull;" if type_use => true,
            b"Lorg/jspecify/annotations/Nullable;" if type_use => false,
            _ => return,
        };
        let destination = match target {
            Target::Value => &mut self.result,
            Target::Parameter(index) => self.parameters.entry(index).or_default(),
        };
        destination.nonnull |= nonnull;
        destination.nullable_or_unknown |= !nonnull;
    }
}

#[derive(Clone, Copy)]
pub(super) enum Attribute {
    Declaration,
    Parameters,
    TypeUse,
}

#[derive(Clone, Copy)]
pub(super) enum Location {
    Field,
    Method(usize),
}

enum Target {
    Value,
    Parameter(u8),
}

pub(super) fn read(
    bytes: &[u8],
    pool: &Pool<'_>,
    attribute: Attribute,
    location: Location,
) -> Option<MemberNullness> {
    let mut input = Input(bytes);
    let mut result = MemberNullness::default();
    if matches!(attribute, Attribute::Parameters) {
        let Location::Method(arity) = location else {
            return None;
        };
        let count = input.u8()?;
        for index in 0..count {
            for _ in 0..input.u16()? {
                let descriptor = annotation(&mut input, pool, MAX_ELEMENT_NESTING)?;
                result.record(Target::Parameter(index), descriptor, false);
            }
        }
        // JVM parameter attribute counts can omit implicit parameters.
        if usize::from(count) != arity {
            result.discard_parameter_positions();
        }
    } else {
        let type_use = matches!(attribute, Attribute::TypeUse);
        for _ in 0..input.u16()? {
            let target = if type_use {
                root_target(&mut input, location)?
            } else {
                Some(Target::Value)
            };
            let descriptor = annotation(&mut input, pool, MAX_ELEMENT_NESTING)?;
            if let Some(target) = target {
                result.record(target, descriptor, type_use);
            }
        }
    }
    input.0.is_empty().then_some(result)
}

fn root_target(input: &mut Input<'_>, location: Location) -> Option<Option<Target>> {
    let kind = input.u8()?;
    // Target records permitted in field_info or method_info by JVMS 4.7.20.
    let target = input.take(match (location, kind) {
        (Location::Field, 0x13) | (Location::Method(_), 0x14 | 0x15) => 0,
        (Location::Method(_), 0x01 | 0x16) => 1,
        (Location::Method(_), 0x12 | 0x17) => 2,
        _ => return None,
    })?;
    let path = input.u8()?;
    input.take(usize::from(path) * 2)?;
    Some(match (location, kind, path) {
        (Location::Field, 0x13, 0) | (Location::Method(_), 0x14, 0) => Some(Target::Value),
        (Location::Method(arity), 0x16, 0) if usize::from(target[0]) < arity => {
            Some(Target::Parameter(target[0]))
        }
        _ => None,
    })
}

fn annotation<'a>(input: &mut Input<'_>, pool: &Pool<'a>, remaining: u8) -> Option<&'a [u8]> {
    let descriptor = pool.utf8(input.u16()?)?;
    for _ in 0..input.u16()? {
        pool.utf8(input.u16()?)?;
        element(input, pool, remaining)?;
    }
    Some(descriptor)
}

fn element(input: &mut Input<'_>, pool: &Pool<'_>, remaining: u8) -> Option<()> {
    let remaining = remaining.checked_sub(1)?;
    match input.u8()? {
        b'B' | b'C' | b'D' | b'F' | b'I' | b'J' | b'S' | b'Z' | b's' | b'c' => {
            input.take(2)?;
        }
        b'e' => {
            input.take(4)?;
        }
        b'@' => {
            annotation(input, pool, remaining)?;
        }
        b'[' => {
            for _ in 0..input.u16()? {
                element(input, pool, remaining)?;
            }
        }
        _ => return None,
    }
    Some(())
}
