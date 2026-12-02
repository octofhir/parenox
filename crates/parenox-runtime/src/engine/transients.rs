//! Session-owned transient maps. A handle never owns or borrows the map,
//! so even a value that contains its own handle cannot form an ownership cycle.
use std::sync::Arc;

use parenox_frontend::reader::MAX_NESTING_DEPTH;

use super::{Value, update::assoc_map_entry, value::Map};

const MAX_TRANSIENTS: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TransientId {
    index: usize,
    generation: u64,
}

#[derive(Default)]
pub(super) struct Transients {
    slots: Vec<Slot>,
    vacant: Vec<usize>,
}

type Entries = Vec<(Value, Value)>;

struct Slot {
    generation: u64,
    editable: Option<EditableMap>,
}

struct EditableMap {
    entries: Entries,
    // Not exposed by meta until the map is persistent again.
    metadata: Option<Arc<Map>>,
}

impl Transients {
    pub(super) fn create(&mut self, map: &Map) -> Result<TransientId, String> {
        let index = if let Some(index) = self.vacant.pop() {
            index
        } else {
            if self.slots.len() == MAX_TRANSIENTS {
                return Err(format!(
                    "Parenox transient map limit ({MAX_TRANSIENTS}) exceeded"
                ));
            }
            let index = self.slots.len();
            self.slots.push(Slot {
                generation: 0,
                editable: None,
            });
            index
        };
        let slot = &mut self.slots[index];
        slot.editable = Some(EditableMap {
            entries: map.items().to_vec(),
            metadata: map.cloned_metadata(),
        });
        Ok(TransientId {
            index,
            generation: slot.generation,
        })
    }

    pub(super) fn assoc(&mut self, id: TransientId, pairs: &[Value]) -> Result<(), String> {
        let editable = self
            .slot_mut(id)?
            .editable
            .as_mut()
            .expect("live transient slot");
        for pair in pairs.chunks(2) {
            let key = &pair[0];
            // Unlike persistent assoc, assoc! uses nil for a missing final
            // value in its variadic form.
            let value = pair.get(1).unwrap_or(&Value::Nil);
            if value.depth() >= MAX_NESTING_DEPTH {
                return Err("Parenox value nesting limit exceeded".into());
            }
            assoc_map_entry(&mut editable.entries, key, value)?;
        }
        Ok(())
    }

    pub(super) fn persistent(&mut self, id: TransientId) -> Result<Value, String> {
        let slot = self.slot_mut(id)?;
        let editable = slot.editable.take().expect("live transient slot");
        let map = Map::new(editable.entries, editable.metadata)
            .expect("transient map fits the value depth limit");
        if let Some(next) = slot.generation.checked_add(1) {
            slot.generation = next;
            self.vacant.push(id.index);
        }
        Ok(Value::Map(map))
    }

    pub(super) fn count(&self, id: TransientId) -> Result<usize, String> {
        self.entries(id).map(|entries| entries.len())
    }

    pub(super) fn get(&self, id: TransientId, key: &Value) -> Result<Option<&Value>, String> {
        Ok(self
            .entries(id)?
            .iter()
            .find_map(|(entry, value)| (entry == key).then_some(value)))
    }

    fn entries(&self, id: TransientId) -> Result<&[(Value, Value)], String> {
        self.slots
            .get(id.index)
            .filter(|slot| slot.generation == id.generation)
            .and_then(|slot| slot.editable.as_ref().map(|map| map.entries.as_slice()))
            .ok_or_else(inactive)
    }

    fn slot_mut(&mut self, id: TransientId) -> Result<&mut Slot, String> {
        self.slots
            .get_mut(id.index)
            .filter(|slot| slot.generation == id.generation && slot.editable.is_some())
            .ok_or_else(inactive)
    }
}

fn inactive() -> String {
    "Transient used after persistent! call".into()
}
