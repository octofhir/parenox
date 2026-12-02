//! Persistent collection operations shared by the evaluator and VM.
use std::sync::Arc;

use super::update::assoc_map_entry;
use super::value::{Collection, Map, Value};

pub(super) fn map_entry_at(map: &Map, index: usize) -> Result<Value, String> {
    map.items().get(index).map_or(Ok(Value::Nil), map_entry)
}

pub(super) fn map_seq(map: &Map, skip: usize) -> Result<Value, String> {
    let entries = map.items().get(skip..).unwrap_or_default();
    if entries.is_empty() {
        return Ok(Value::Nil);
    }
    let items = entries
        .iter()
        .map(map_entry)
        .collect::<Result<Vec<_>, _>>()?;
    Value::list(items).ok_or_else(nesting_limit)
}

pub(super) fn last(value: &Value) -> Result<Value, String> {
    if let Value::Map(map) = value {
        return map.items().last().map_or(Ok(Value::Nil), map_entry);
    }
    Ok(tail_items(value, "last")?
        .last()
        .cloned()
        .unwrap_or(Value::Nil))
}

pub(super) fn butlast(value: &Value) -> Result<Value, String> {
    let prefix = if let Value::Map(map) = value {
        let entries = map.items();
        entries[..entries.len().saturating_sub(1)]
            .iter()
            .map(map_entry)
            .collect::<Result<Vec<_>, _>>()?
    } else {
        let items = tail_items(value, "butlast")?;
        items[..items.len().saturating_sub(1)].to_vec()
    };
    butlast_items(prefix)
}

pub(super) fn butlast_items(prefix: Vec<Value>) -> Result<Value, String> {
    if prefix.is_empty() {
        return Ok(Value::Nil);
    }
    // Clojure takes seq of the vector it accumulated, retaining chunking.
    Collection::sequence(prefix, true)
        .map(Value::List)
        .ok_or_else(nesting_limit)
}

fn tail_items<'a>(value: &'a Value, name: &str) -> Result<&'a [Value], String> {
    match value {
        Value::Nil => Ok(&[]),
        Value::List(items) | Value::Vector(items) | Value::MapEntry(items) => Ok(items.items()),
        Value::Queue(queue) => Ok(queue.items()),
        _ => Err(format!(
            "Parenox {name} supports nil, lists, vectors, map entries, maps and queues"
        )),
    }
}

fn map_entry((key, value): &(Value, Value)) -> Result<Value, String> {
    Value::map_entry(key.clone(), value.clone()).ok_or_else(nesting_limit)
}

pub(super) fn empty(value: &Value) -> Result<Value, String> {
    let result = match value {
        Value::Nil | Value::MapEntry(_) => return Ok(Value::Nil),
        Value::List(_) => Value::list(Vec::new()),
        Value::Vector(_) => Value::vector(Vec::new()),
        Value::Map(map) => map.with_entries(Vec::new()).map(Value::Map),
        Value::Queue(queue) => queue.with_items(Vec::new()).map(Arc::new).map(Value::Queue),
        _ => {
            return Err(
                "Parenox empty supports nil, lists, vectors, maps, map entries and queues".into(),
            );
        }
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
        Value::Queue(queue) => (queue.items(), &[][..]),
        _ => {
            return Err(
                "Parenox into source supports nil, lists, vectors, maps, map entries and queues"
                    .into(),
            );
        }
    };
    collect(target, items, entries, "into")
}

pub(super) fn conj(target: &Value, items: &[Value]) -> Result<Value, String> {
    if items.is_empty() {
        return Ok(target.clone());
    }
    if let Value::Set(set) = target {
        return set.conj(items);
    }
    collect(target, items, &[], "conj")
}

pub(super) fn peek(value: &Value) -> Result<Value, String> {
    match value {
        Value::Nil => Ok(Value::Nil),
        Value::Queue(queue) => Ok(queue.items().first().cloned().unwrap_or(Value::Nil)),
        _ => Err("Parenox peek supports queues and nil".into()),
    }
}

pub(super) fn pop(value: &Value) -> Result<Value, String> {
    match value {
        Value::Nil => Ok(Value::Nil),
        Value::Queue(queue) if queue.items().is_empty() => Ok(value.clone()),
        Value::Queue(queue) => Ok(Value::Queue(Arc::new(queue.popped()))),
        _ => Err("Parenox pop supports queues and nil".into()),
    }
}

fn collect(
    target: &Value,
    items: &[Value],
    entries: &[(Value, Value)],
    operation: &str,
) -> Result<Value, String> {
    let target_items = match target {
        Value::Map(map) => return into_map(map, items, entries, operation),
        Value::Nil => &[],
        Value::List(values) | Value::Vector(values) | Value::MapEntry(values) => values.items(),
        Value::Queue(queue) => queue.items(),
        _ => {
            return Err(format!(
                "Parenox {operation} target supports nil, lists, vectors, maps, map entries and queues"
            ));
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
    for entry in entries {
        result.push(map_entry(entry)?);
    }
    if prepend {
        result.reverse();
        result.extend_from_slice(target_items);
        Value::list(result).ok_or_else(nesting_limit)
    } else if let Value::Queue(queue) = target {
        queue
            .with_items(result)
            .map(Arc::new)
            .map(Value::Queue)
            .ok_or_else(nesting_limit)
    } else {
        Value::vector(result).ok_or_else(nesting_limit)
    }
}

fn into_map(
    map: &Map,
    items: &[Value],
    entries: &[(Value, Value)],
    operation: &str,
) -> Result<Value, String> {
    if items.is_empty() && entries.is_empty() {
        return Ok(Value::Map(map.clone()));
    }
    let mut result = map.items().to_vec();
    for item in items {
        add_map_item(&mut result, item, operation)?;
    }
    for (key, value) in entries {
        assoc_map_entry(&mut result, key, value)?;
    }
    map.with_entries(result)
        .map(Value::Map)
        .ok_or_else(nesting_limit)
}

fn add_map_item(
    result: &mut Vec<(Value, Value)>,
    item: &Value,
    operation: &str,
) -> Result<(), String> {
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
        Value::List(_) | Value::Queue(_) => {
            let values = match item {
                Value::List(values) => values.items(),
                Value::Queue(queue) => queue.items(),
                _ => unreachable!("checked sequential map input"),
            };
            for value in values {
                let Value::MapEntry(pair) = value else {
                    return Err(format!(
                        "Parenox {operation} map requires map entries in a nested sequence"
                    ));
                };
                let [key, value] = pair.items() else {
                    unreachable!("map entries are pairs");
                };
                assoc_map_entry(result, key, value)?;
            }
        }
        _ => {
            return Err(format!(
                "Parenox {operation} map requires map entries, pair vectors, maps or nil"
            ));
        }
    }
    Ok(())
}

fn nesting_limit() -> String {
    "Parenox value nesting limit exceeded".into()
}
