//! Explicit annotations on the outer result type of a JVM method.
use super::{Input, Pool};

const MAX_ELEMENT_NESTING: u8 = 24;

#[derive(Default)]
pub(super) struct ReturnAnnotations {
    nonnull: bool,
    nullable_or_unknown: bool,
}

impl ReturnAnnotations {
    pub(super) fn merge(&mut self, other: Self) {
        self.nonnull |= other.nonnull;
        self.nullable_or_unknown |= other.nullable_or_unknown;
    }

    pub(super) fn is_nonnull(&self) -> bool {
        self.nonnull && !self.nullable_or_unknown
    }
}

pub(super) fn read(bytes: &[u8], pool: &Pool<'_>, type_use: bool) -> Option<ReturnAnnotations> {
    let mut input = Input(bytes);
    let mut result = ReturnAnnotations::default();
    for _ in 0..input.u16()? {
        let return_target = !type_use || root_return_target(&mut input)?;
        let descriptor = annotation(&mut input, pool, MAX_ELEMENT_NESTING)?;
        if return_target {
            match descriptor {
                b"Lorg/jetbrains/annotations/NotNull;" => result.nonnull = true,
                b"Lorg/jetbrains/annotations/Nullable;"
                | b"Lorg/jetbrains/annotations/UnknownNullability;" => {
                    result.nullable_or_unknown = true;
                }
                b"Lorg/jspecify/annotations/NonNull;" if type_use => result.nonnull = true,
                b"Lorg/jspecify/annotations/Nullable;" if type_use => {
                    result.nullable_or_unknown = true;
                }
                _ => {}
            }
        }
    }
    input.0.is_empty().then_some(result)
}

fn root_return_target(input: &mut Input<'_>) -> Option<bool> {
    let kind = input.u8()?;
    // Target records permitted in method_info by JVMS 4.7.20.
    input.take(match kind {
        0x01 | 0x16 => 1,
        0x12 | 0x17 => 2,
        0x14 | 0x15 => 0,
        _ => return None,
    })?;
    let path = input.u8()?;
    input.take(usize::from(path) * 2)?;
    Some(kind == 0x14 && path == 0)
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
