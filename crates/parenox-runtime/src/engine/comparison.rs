use std::cmp::Ordering;

use super::Value;

pub(super) fn compare(left: &Value, right: &Value) -> Result<Value, String> {
    let ordering = match (left, right) {
        (Value::Nil, Value::Nil) => Ordering::Equal,
        (Value::Nil, Value::Integer(_)) => Ordering::Less,
        (Value::Integer(_), Value::Nil) => Ordering::Greater,
        (Value::Integer(left), Value::Integer(right)) => left.cmp(right),
        _ => return Err("Parenox compare supports only Long and nil".into()),
    };
    Ok(Value::Integer(match ordering {
        Ordering::Less => -1,
        Ordering::Equal => 0,
        Ordering::Greater => 1,
    }))
}
