//! Value equality for the subset supported by the built-in evaluator.
use std::collections::{HashMap, HashSet};
use std::ptr;

use super::{Value, sets::Set};

type Compared = HashSet<(*const (), *const ())>;

// Unordered membership is speculative: a candidate mismatch must not be
// treated as a previously successful comparison. Memoize complete results
// across nested set comparisons of the same immutable backing arrays.
#[derive(Default)]
struct SetPairs(Option<HashMap<(*const Value, *const Value), bool>>);

impl SetPairs {
    fn compare(&mut self, left: &Set, right: &Set) -> Result<bool, String> {
        let (left, right) = (left.items(), right.items());
        if left.len() != right.len() {
            return Ok(false);
        }
        if ptr::eq(left, right) || left.is_empty() {
            return Ok(true);
        }
        let key = (left.as_ptr(), right.as_ptr());
        if let Some(result) = self.0.as_ref().and_then(|pairs| pairs.get(&key)) {
            return Ok(*result);
        }
        let mut matched = true;
        for item in left {
            if !self.contains(right, item)? {
                matched = false;
                break;
            }
        }
        self.0.get_or_insert_with(HashMap::new).insert(key, matched);
        Ok(matched)
    }

    fn contains(&mut self, items: &[Value], candidate: &Value) -> Result<bool, String> {
        for item in items {
            if equivalent_with_sets(item, candidate, self)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

pub(super) fn equivalent_sets(left: &Set, right: &Set) -> Result<bool, String> {
    SetPairs::default().compare(left, right)
}

pub(super) fn contains(items: &[Value], candidate: &Value) -> Result<bool, String> {
    SetPairs::default().contains(items, candidate)
}

pub(super) fn equivalent(left: &Value, right: &Value) -> Result<bool, String> {
    equivalent_with_sets(left, right, &mut SetPairs::default())
}

fn equivalent_with_sets(
    mut left: &Value,
    mut right: &Value,
    sets: &mut SetPairs,
) -> Result<bool, String> {
    let mut pending = Vec::new();
    let mut compared = HashSet::new();
    loop {
        match (left, right) {
            (Value::LazySeq(_), _) | (_, Value::LazySeq(_)) => {
                return Err("Parenox does not support comparing lazy sequence values".into());
            }
            (Value::LazyMap(_), _) | (_, Value::LazyMap(_)) => {
                return Err("Parenox does not support comparing lazy map values".into());
            }
            (left, right)
                if let Some(left) = sequential(left)
                    && let Some(right) = sequential(right) =>
            {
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
            (Value::Set(left), Value::Set(right)) => {
                if !sets.compare(left, right)? {
                    return Ok(false);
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

pub(super) fn sequential(value: &Value) -> Option<&[Value]> {
    match value {
        Value::List(items) | Value::Vector(items) | Value::MapEntry(items) => Some(items.items()),
        Value::Queue(queue) => Some(queue.items()),
        _ => None,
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
