//! Session-owned volatile cells. Handles do not own their contents, so a cell
//! can contain itself (directly or through a closure) without an Arc cycle.
use super::Value;

const MAX_VOLATILES: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct VolatileId(usize);

#[derive(Default)]
pub(super) struct Volatiles(Vec<Value>);

impl Volatiles {
    pub(super) fn create(&mut self, value: Value) -> Result<Value, String> {
        let index = self.0.len();
        if index == MAX_VOLATILES {
            return Err(format!("Parenox volatile limit ({MAX_VOLATILES}) exceeded"));
        }
        self.0
            .try_reserve(1)
            .map_err(|error| format!("Cannot store volatile value: {error}"))?;
        self.0.push(value);
        Ok(Value::Volatile(VolatileId(index)))
    }

    pub(super) fn get(&self, id: VolatileId) -> &Value {
        &self.0[id.0]
    }

    pub(super) fn reset(&mut self, id: VolatileId, value: &Value) -> Value {
        self.0[id.0] = value.clone();
        value.clone()
    }
}
