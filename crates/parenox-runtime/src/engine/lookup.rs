//! Lookup in values supported by the built-in Clojure runtime.
use super::Value;

pub(super) fn index(key: &Value) -> Option<usize> {
    let Value::Integer(key) = key else {
        return None;
    };
    // Clojure's indexed get and contains? narrow an integer key to JVM int
    // before comparing it with the collection's bounds.
    usize::try_from(*key as i32).ok()
}

fn string_contains(text: &str, key: &Value) -> bool {
    index(key).is_some_and(|at| text.encode_utf16().nth(at).is_some())
}

pub(super) fn get<'a>(collection: &'a Value, key: &Value) -> Result<Option<&'a Value>, String> {
    Ok(match collection {
        Value::Map(map) => map
            .items()
            .iter()
            .find_map(|(entry, value)| (entry == key).then_some(value)),
        Value::Vector(items) | Value::MapEntry(items) => {
            index(key).and_then(|at| items.items().get(at))
        }
        Value::String(text) if string_contains(text, key) => {
            return Err("Parenox does not support Character results from string lookup".into());
        }
        Value::Set(_) => return Err("Parenox set lookup supports contains? only".into()),
        Value::TransientMap(_) => {
            return Err("Parenox transient lookup requires a direct get".into());
        }
        _ => None,
    })
}

pub(super) fn find<'a>(collection: &'a Value, key: &Value) -> Result<Option<&'a Value>, String> {
    match collection {
        Value::Map(_) | Value::Vector(_) | Value::MapEntry(_) | Value::Nil => get(collection, key),
        _ => Err("Parenox find supports maps, vectors, map entries and nil".into()),
    }
}

pub(super) fn get_in<'a>(mut value: &'a Value, path: &Value) -> Result<Option<&'a Value>, String> {
    let path = match path {
        Value::Nil => &[],
        Value::Vector(path) | Value::List(path) | Value::MapEntry(path) => path.items(),
        _ => return Err("Parenox get-in supports nil, vector and list paths".into()),
    };
    for key in path {
        let Some(next) = get(value, key)? else {
            return Ok(None);
        };
        value = next;
    }
    Ok(Some(value))
}

pub(super) fn contains(collection: &Value, key: &Value) -> Result<bool, String> {
    match collection {
        Value::Map(_) | Value::Vector(_) | Value::MapEntry(_) | Value::Nil => {
            get(collection, key).map(|v| v.is_some())
        }
        Value::Set(set) => set.contains(key),
        Value::String(text) if matches!(key, Value::Integer(_)) => Ok(string_contains(text, key)),
        _ => Err(
            "contains? is only supported on maps, vectors, sets, nil and strings with integer keys"
                .into(),
        ),
    }
}
