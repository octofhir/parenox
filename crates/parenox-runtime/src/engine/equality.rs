//! Value equality for the subset supported by the built-in evaluator.
use std::collections::HashSet;
use std::ptr;

use super::Value;

type Compared = HashSet<(*const (), *const ())>;

pub(super) fn equivalent(mut left: &Value, mut right: &Value) -> Result<bool, String> {
    let mut pending = Vec::new();
    let mut compared = HashSet::new();
    loop {
        match (left, right) {
            (Value::LazyMap(_), _) | (_, Value::LazyMap(_)) => {
                return Err("Parenox does not support comparing lazy map values".into());
            }
            (
                Value::List(left) | Value::Vector(left) | Value::MapEntry(left),
                Value::List(right) | Value::Vector(right) | Value::MapEntry(right),
            ) => {
                let (left, right) = (left.items(), right.items());
                if left.len() != right.len() {
                    return Ok(false);
                }
                if need_items(left, right, &mut compared) {
                    pending.extend(left.iter().zip(right));
                }
            }
            (Value::Map(left), Value::Map(right)) => {
                let (left, right) = (left.items(), right.items());
                if left.len() != right.len() {
                    return Ok(false);
                }
                if need_items(left, right, &mut compared) {
                    for (key, value) in left {
                        // The evaluator only stores scalar keys. Their Rust
                        // equality already matches the supported JVM values.
                        let Some((_, other)) = right.iter().find(|(k, _)| k == key) else {
                            return Ok(false);
                        };
                        pending.push((value, other));
                    }
                }
            }
            _ if left != right => return Ok(false),
            _ => {}
        }
        let Some((next_left, next_right)) = pending.pop() else {
            return Ok(true);
        };
        (left, right) = (next_left, next_right);
    }
}

fn need_items<T>(left: &[T], right: &[T], compared: &mut Compared) -> bool {
    // Both immutable collections remain live for the whole comparison.
    // Compare each pair of backing arrays once even if they are reused by
    // many parents (for example repeatedly building [previous previous]).
    !left.is_empty()
        && !ptr::eq(left, right)
        && compared.insert((left.as_ptr().cast(), right.as_ptr().cast()))
}
