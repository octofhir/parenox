//! Persistent sets over a bounded number of native values. Storage keeps
//! insertion order for diagnostics; membership/equality never uses that order.
use std::collections::HashSet;
use std::sync::Arc;

use parenox_frontend::reader::MAX_NESTING_DEPTH;

use super::{Value, equality};

// A flat array fits the small-data runtime, but bounds linear membership and
// the amount of copying on update. This is not a JVM hash-trie implementation.
const MAX_SET_ENTRIES: usize = 256;

#[derive(Clone, Debug)]
pub(super) struct Set {
    values: Arc<[Value]>,
    depth: u16,
}

impl PartialEq for Set {
    fn eq(&self, other: &Self) -> bool {
        equality::equivalent_sets(self, other).expect("set members support equality")
    }
}

impl Eq for Set {}

impl Set {
    pub(super) fn literal(values: Vec<Value>) -> Result<Value, String> {
        if values.len() > MAX_SET_ENTRIES {
            return Err(size_limit());
        }
        for (index, value) in values.iter().enumerate() {
            check_member(value)?;
            if equality::contains(&values[..index], value)? {
                return Err(duplicate_key(value));
            }
        }
        Self::from_values(values)
    }

    pub(super) fn items(&self) -> &[Value] {
        &self.values
    }

    pub(super) fn depth(&self) -> usize {
        self.depth.into()
    }

    pub(super) fn contains(&self, value: &Value) -> Result<bool, String> {
        check_member(value)?;
        equality::contains(self.items(), value)
    }

    pub(super) fn conj(&self, additions: &[Value]) -> Result<Value, String> {
        let mut updated: Option<Vec<Value>> = None;
        for value in additions {
            check_member(value)?;
            let current = updated.as_deref().unwrap_or(self.items());
            if equality::contains(current, value)? {
                continue;
            }
            if current.len() == MAX_SET_ENTRIES {
                return Err(size_limit());
            }
            updated
                .get_or_insert_with(|| self.items().to_vec())
                .push(value.clone());
        }
        match updated {
            Some(updated) => Self::from_values(updated),
            None => Ok(Value::Set(self.clone())),
        }
    }

    fn from_values(values: Vec<Value>) -> Result<Value, String> {
        let depth = 1 + values.iter().map(Value::depth).max().unwrap_or(0);
        if depth > MAX_NESTING_DEPTH {
            return Err("Parenox value nesting limit exceeded".into());
        }
        Ok(Value::Set(Self {
            values: values.into(),
            depth: depth.try_into().expect("depth fits in u16"),
        }))
    }
}

fn duplicate_key(value: &Value) -> String {
    // Rendering a structural value can unfold an arbitrarily large shared
    // DAG, even after the bounded equality test has already completed.
    let small_scalar = match value {
        Value::Nil => return "Duplicate key: null".into(),
        Value::Bool(_) | Value::Integer(_) => true,
        Value::String(text) | Value::Symbol(text) => text.len() <= 128,
        Value::Keyword { namespace, name } => {
            name.len()
                .saturating_add(namespace.as_ref().map_or(0, |name| name.len()))
                <= 128
        }
        _ => false,
    };
    if small_scalar {
        format!("Duplicate key: {}", value.display(false))
    } else {
        "Duplicate key: equal set elements".into()
    }
}

fn size_limit() -> String {
    format!("Parenox set item limit ({MAX_SET_ENTRIES}) exceeded")
}

fn check_member(value: &Value) -> Result<(), String> {
    let mut pending = Vec::new();
    let mut seen = HashSet::new();
    let mut next = Some(value);
    while let Some(value) = next.take().or_else(|| pending.pop()) {
        if let Some(items) = equality::sequential(value) {
            if !items.is_empty() && seen.insert(items.as_ptr().cast::<()>()) {
                pending.extend(items);
            }
            continue;
        }
        match value {
            Value::Nil
            | Value::Bool(_)
            | Value::Integer(_)
            | Value::String(_)
            | Value::Keyword { .. }
            | Value::Symbol(_)
            // Every nested set already validated its members.
            | Value::Set(_) => {}
            Value::Map(map) => {
                let entries = map.items();
                if !entries.is_empty() && seen.insert(entries.as_ptr().cast::<()>()) {
                    // Map keys are restricted to stable scalar values by the
                    // map operations. Metadata is ignored by equality.
                    pending.extend(entries.iter().map(|(_, value)| value));
                }
            }
            _ => {
                return Err("Parenox set members support portable scalars and strict collections only".into());
            }
        }
    }
    Ok(())
}
