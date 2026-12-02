//! Session-owned memoization for lazy map. Handles do not own their backing
//! storage: a mapper can return its own sequence without forming an Arc cycle.
use super::{Value, value::Collection};

const MAP_LIMIT: usize = 1024;
const MEMO_LIMIT: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LazyMapId {
    slot: usize,
    offset: usize,
}

impl LazyMapId {
    pub(super) fn same_map(self, other: Self) -> bool {
        self.slot == other.slot
    }

    pub(super) fn offset(self) -> usize {
        self.offset
    }

    pub(super) fn advance(self, count: usize) -> Self {
        Self {
            offset: self.offset + count,
            ..self
        }
    }
}

#[derive(Default)]
pub(super) struct LazyMaps {
    slots: Vec<LazyMap>,
    memoized: usize,
}

struct LazyMap {
    input: Option<(Value, Collection<Value>)>,
    memo: Vec<Value>,
    len: usize,
}

impl LazyMaps {
    pub(super) fn create(&mut self, mapper: Value, source: Value) -> Result<Value, String> {
        let input = match source {
            Value::Nil => None,
            Value::List(items) | Value::Vector(items) | Value::MapEntry(items) => {
                Some((mapper, items))
            }
            _ => return Err("Parenox map supports nil, lists, vectors and map entries".into()),
        };
        let len = input.as_ref().map_or(0, |(_, input)| input.items().len());
        let slot = self.slots.len();
        if slot == MAP_LIMIT {
            return Err(format!("Parenox lazy map limit ({MAP_LIMIT}) exceeded"));
        }
        self.slots.push(LazyMap {
            input: input.filter(|_| len != 0),
            memo: Vec::new(),
            len,
        });
        Ok(Value::LazyMap(LazyMapId { slot, offset: 0 }))
    }

    pub(super) fn len(&self, id: LazyMapId) -> usize {
        self.slots[id.slot].len
    }

    pub(super) fn realized_len(&self, id: LazyMapId) -> usize {
        self.slots[id.slot].memo.len()
    }

    pub(super) fn value(&self, id: LazyMapId) -> Option<&Value> {
        self.slots[id.slot].memo.get(id.offset)
    }

    pub(super) fn batch_end(&self, id: LazyMapId, index: usize) -> usize {
        let (_, input) = self.slots[id.slot]
            .input
            .as_ref()
            .expect("an unfinished map has an input");
        input.chunk_end(index)
    }

    pub(super) fn pending_at(&self, id: LazyMapId, index: usize) -> Option<(Value, Value)> {
        let (mapper, source) = self.slots[id.slot].input.as_ref()?;
        Some((mapper.clone(), source.items().get(index)?.clone()))
    }

    pub(super) fn realized_tail(&self, id: LazyMapId) -> &[Value] {
        &self.slots[id.slot].memo[id.offset..]
    }

    pub(super) fn push_batch(&mut self, id: LazyMapId, values: Vec<Value>) -> Result<(), String> {
        let map = &mut self.slots[id.slot];
        debug_assert!(map.memo.len() + values.len() <= map.len);
        if values.len() > MEMO_LIMIT - self.memoized {
            return Err(format!(
                "Parenox lazy map memo limit ({MEMO_LIMIT}) exceeded"
            ));
        }
        map.memo
            .try_reserve(values.len())
            .map_err(|error| format!("Cannot memoize lazy map values: {error}"))?;
        self.memoized += values.len();
        map.memo.extend(values);
        if map.memo.len() == map.len {
            // A fully realized map no longer needs its mapper or input.
            map.input = None;
        }
        Ok(())
    }
}
