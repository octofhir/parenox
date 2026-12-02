//! Persistent updates for the built-in evaluator's small maps and vectors.
use super::lookup::index;
use super::value::{MAX_MAP_ENTRIES, Value};

pub(super) fn assoc(collection: &Value, pairs: &[Value]) -> Result<Value, String> {
    let (pairs, []) = pairs.as_chunks::<2>() else {
        return Err(
            "assoc expects even number of arguments after map/vector, found odd number".into(),
        );
    };
    match collection {
        Value::Nil => assoc_map(Vec::new(), pairs),
        Value::Map(map) => assoc_map(map.items().to_vec(), pairs),
        Value::Vector(items) => {
            let mut items = items.items().to_vec();
            for [key, value] in pairs {
                if !matches!(key, Value::Integer(_)) {
                    return Err("Key must be integer".into());
                }
                let at = index(key).ok_or_else(vector_bounds)?;
                if at == items.len() {
                    items.push(value.clone());
                } else {
                    let slot = items.get_mut(at).ok_or_else(vector_bounds)?;
                    *slot = value.clone();
                }
            }
            checked(Value::vector(items))
        }
        _ => Err("Parenox assoc supports maps, vectors and nil".into()),
    }
}

fn assoc_map(mut entries: Vec<(Value, Value)>, pairs: &[[Value; 2]]) -> Result<Value, String> {
    for [key, value] in pairs {
        assoc_map_entry(&mut entries, key, value)?;
    }
    checked(Value::map(entries))
}

pub(super) fn assoc_map_entry(
    entries: &mut Vec<(Value, Value)>,
    key: &Value,
    value: &Value,
) -> Result<(), String> {
    if !key.is_scalar_map_key() {
        return Err("Parenox supports scalar map keys".into());
    }
    if let Some((_, stored)) = entries.iter_mut().find(|(existing, _)| existing == key) {
        *stored = value.clone();
    } else {
        if entries.len() == MAX_MAP_ENTRIES {
            return Err(format!(
                "Parenox supports up to {MAX_MAP_ENTRIES} entries in a map"
            ));
        }
        entries.push((key.clone(), value.clone()));
    }
    Ok(())
}

pub(super) fn dissoc(collection: &Value, keys: &[Value]) -> Result<Value, String> {
    if keys.is_empty() || matches!(collection, Value::Nil) {
        return Ok(collection.clone());
    }
    let Value::Map(map) = collection else {
        return Err("Parenox dissoc with keys supports maps and nil".into());
    };
    let mut entries = map.items().to_vec();
    entries.retain(|(key, _)| !keys.contains(key));
    checked(Value::map(entries))
}

fn checked(value: Option<Value>) -> Result<Value, String> {
    value.ok_or_else(|| "Parenox value nesting limit exceeded".into())
}

fn vector_bounds() -> String {
    "Vector assoc index out of bounds".into()
}
