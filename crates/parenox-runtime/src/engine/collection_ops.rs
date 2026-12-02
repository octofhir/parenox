//! Persistent collection operations shared by the evaluator and VM.
use super::update::assoc_map_entry;
use super::value::{Map, Value};

pub(super) fn empty(value: &Value) -> Result<Value, String> {
    let result = match value {
        Value::Nil | Value::MapEntry(_) => return Ok(Value::Nil),
        Value::List(_) => Value::list(Vec::new()),
        Value::Vector(_) => Value::vector(Vec::new()),
        Value::Map(map) => map.with_entries(Vec::new()).map(Value::Map),
        _ => return Err("Parenox empty supports nil, lists, vectors, maps and map entries".into()),
    };
    result.ok_or_else(nesting_limit)
}

pub(super) fn into(target: &Value, source: &Value) -> Result<Value, String> {
    let (items, entries) = match source {
        Value::Nil => (&[][..], &[][..]),
        Value::List(values) | Value::Vector(values) | Value::MapEntry(values) => {
            (values.items(), &[][..])
        }
        Value::Map(map) => (&[][..], map.items()),
        _ => {
            return Err(
                "Parenox into source supports nil, lists, vectors, maps and map entries".into(),
            );
        }
    };
    let target_items = match target {
        Value::Map(map) => return into_map(map, items, entries),
        Value::Nil => &[],
        Value::List(values) | Value::Vector(values) | Value::MapEntry(values) => values.items(),
        _ => {
            return Err(
                "Parenox into target supports nil, lists, vectors, maps and map entries".into(),
            );
        }
    };
    if items.is_empty() && entries.is_empty() {
        return Ok(target.clone());
    }

    let mut result = Vec::with_capacity(target_items.len() + items.len() + entries.len());
    let prepend = matches!(target, Value::Nil | Value::List(_));
    if !prepend {
        result.extend_from_slice(target_items);
    }
    result.extend_from_slice(items);
    for (key, value) in entries {
        let entry = Value::map_entry(key.clone(), value.clone()).ok_or_else(nesting_limit)?;
        result.push(entry);
    }
    if prepend {
        result.reverse();
        result.extend_from_slice(target_items);
        Value::list(result).ok_or_else(nesting_limit)
    } else {
        Value::vector(result).ok_or_else(nesting_limit)
    }
}

fn into_map(map: &Map, items: &[Value], entries: &[(Value, Value)]) -> Result<Value, String> {
    if items.is_empty() && entries.is_empty() {
        return Ok(Value::Map(map.clone()));
    }
    let mut result = map.items().to_vec();
    for item in items {
        add_map_item(&mut result, item)?;
    }
    for (key, value) in entries {
        assoc_map_entry(&mut result, key, value)?;
    }
    map.with_entries(result)
        .map(Value::Map)
        .ok_or_else(nesting_limit)
}

fn add_map_item(result: &mut Vec<(Value, Value)>, item: &Value) -> Result<(), String> {
    match item {
        Value::Nil => {}
        Value::Vector(pair) | Value::MapEntry(pair) => {
            let [key, value] = pair.items() else {
                return Err("Vector arg to map conj must be a pair".into());
            };
            assoc_map_entry(result, key, value)?;
        }
        Value::Map(map) => {
            for (key, value) in map.items() {
                assoc_map_entry(result, key, value)?;
            }
        }
        Value::List(values) => {
            for value in values.items() {
                let Value::MapEntry(pair) = value else {
                    return Err("Parenox into map requires map entries in a nested list".into());
                };
                let [key, value] = pair.items() else {
                    unreachable!("map entries are pairs");
                };
                assoc_map_entry(result, key, value)?;
            }
        }
        _ => return Err("Parenox into map requires map entries, pair vectors, maps or nil".into()),
    }
    Ok(())
}

fn nesting_limit() -> String {
    "Parenox value nesting limit exceeded".into()
}
