//! Session-owned memoization for lazy map. Handles do not own their backing
//! storage: a mapper can return its own sequence without forming an Arc cycle.
use parenox_frontend::reader::MAX_NESTING_DEPTH;

use super::{
    Value,
    concat::Concat,
    sequence::{CHUNK_SIZE, ProducerId, Transductions},
    value::Collection,
};

const MAP_LIMIT: usize = 1024;
const MEMO_LIMIT: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LazyMapId {
    slot: usize,
    offset: usize,
}

impl LazyMapId {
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
    slots: Vec<Slot>,
    // Realized values and stored strict prefixes share one item budget.
    retained: usize,
}

enum Slot {
    Source(LazyMap),
    // A strict apply prefix followed by a view of a Source, never another
    // Prefix. Advancing through either part uses one absolute view index.
    Prefix { strict: Vec<Value>, tail: LazyMapId },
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
        self.add(Slot::Source(LazyMap {
            input: input.filter(|_| len != 0),
            memo: Vec::new(),
            len,
        }))
    }

    fn add(&mut self, slot: Slot) -> Result<Value, String> {
        let index = self.slots.len();
        if index == MAP_LIMIT {
            return Err(format!("Parenox lazy map limit ({MAP_LIMIT}) exceeded"));
        }
        self.slots.push(slot);
        Ok(Value::LazyMap(LazyMapId {
            slot: index,
            offset: 0,
        }))
    }

    fn view(&self, id: LazyMapId) -> (&[Value], LazyMapId) {
        match &self.slots[id.slot] {
            Slot::Source(_) => (
                &[],
                LazyMapId {
                    slot: id.slot,
                    offset: 0,
                },
            ),
            Slot::Prefix { strict, tail } => (strict, *tail),
        }
    }

    fn source(&self, id: LazyMapId) -> &LazyMap {
        let Slot::Source(map) = &self.slots[id.slot] else {
            unreachable!("view must point directly to a source");
        };
        map
    }

    pub(super) fn same_source(&self, left: LazyMapId, right: LazyMapId) -> bool {
        self.view(left).1.slot == self.view(right).1.slot
    }

    pub(super) fn prepend(
        &mut self,
        mut prefix: Vec<Value>,
        id: LazyMapId,
    ) -> Result<Value, String> {
        if id.offset == self.len(id) {
            return if prefix.is_empty() {
                Ok(Value::Nil)
            } else {
                Value::list(prefix).ok_or_else(nesting_limit)
            };
        }
        let (strict, tail) = self.view(id);
        if prefix.is_empty() {
            return Ok(Value::LazyMap(if id.offset < strict.len() {
                id
            } else {
                tail.advance(id.offset - strict.len())
            }));
        }
        if prefix
            .iter()
            .any(|value| value.depth() >= MAX_NESTING_DEPTH)
        {
            return Err(nesting_limit());
        }
        // Re-applying a variadic function can add another prefix. Copy only
        // evaluated arguments, never the mapped tail or its memo.
        let remaining = strict.get(id.offset..).unwrap_or_default();
        let available = MEMO_LIMIT - self.retained;
        if prefix.len() > available || remaining.len() > available - prefix.len() {
            return Err(format!(
                "Parenox lazy map prefix limit ({MEMO_LIMIT}) exceeded"
            ));
        }
        prefix
            .try_reserve(remaining.len())
            .map_err(|error| format!("Cannot stage apply rest arguments: {error}"))?;
        prefix.extend_from_slice(remaining);
        let retained = prefix.len();
        let tail = tail.advance(id.offset.saturating_sub(strict.len()));
        let value = self.add(Slot::Prefix {
            strict: prefix,
            tail,
        })?;
        self.retained += retained;
        Ok(value)
    }

    pub(super) fn len(&self, id: LazyMapId) -> usize {
        let (strict, tail) = self.view(id);
        strict.len() + (self.source(tail).len - tail.offset)
    }

    pub(super) fn realized_len(&self, id: LazyMapId) -> usize {
        let (strict, tail) = self.view(id);
        strict.len() + (self.source(tail).memo.len() - tail.offset)
    }

    pub(super) fn value(&self, id: LazyMapId) -> Option<&Value> {
        let (strict, tail) = self.view(id);
        if let Some(value) = strict.get(id.offset) {
            return Some(value);
        }
        self.source(tail)
            .memo
            .get(tail.offset + (id.offset - strict.len()))
    }

    pub(super) fn batch_end(&self, id: LazyMapId, index: usize) -> usize {
        let (strict, tail) = self.view(id);
        let (_, input) = self
            .source(tail)
            .input
            .as_ref()
            .expect("an unfinished map has an input");
        let index = tail.offset + (index - strict.len());
        strict.len() + (input.chunk_end(index) - tail.offset)
    }

    pub(super) fn pending_at(&self, id: LazyMapId, index: usize) -> Option<(Value, Value)> {
        let (strict, tail) = self.view(id);
        let (mapper, source) = self.source(tail).input.as_ref()?;
        let index = tail.offset + (index - strict.len());
        Some((mapper.clone(), source.items().get(index)?.clone()))
    }

    pub(super) fn realized_tail(&self, id: LazyMapId) -> [&[Value]; 2] {
        let (strict, tail) = self.view(id);
        [
            &strict[id.offset.min(strict.len())..],
            &self.source(tail).memo[tail.offset + id.offset.saturating_sub(strict.len())..],
        ]
    }

    pub(super) fn push_batch(&mut self, id: LazyMapId, values: Vec<Value>) -> Result<(), String> {
        let index = self.view(id).1.slot;
        let Slot::Source(map) = &mut self.slots[index] else {
            unreachable!("view must point directly to a source");
        };
        debug_assert!(map.memo.len() + values.len() <= map.len);
        if values.len() > MEMO_LIMIT - self.retained {
            return Err(format!(
                "Parenox lazy map memo limit ({MEMO_LIMIT}) exceeded"
            ));
        }
        map.memo
            .try_reserve(values.len())
            .map_err(|error| format!("Cannot memoize lazy map values: {error}"))?;
        self.retained += values.len();
        map.memo.extend(values);
        if map.memo.len() == map.len {
            // A fully realized map no longer needs its mapper or input.
            map.input = None;
        }
        Ok(())
    }
}

fn nesting_limit() -> String {
    "Parenox value nesting limit exceeded".into()
}

// Entries never own another entry. In particular a thunk, or a cell returned
// by a thunk, can contain its own handle without introducing an Arc cycle.
const SEQUENCE_LIMIT: usize = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LazySeqId {
    slot: usize,
    offset: usize,
}

impl LazySeqId {
    pub(super) fn offset(self) -> usize {
        self.offset
    }

    pub(super) fn advance(self) -> Self {
        Self {
            offset: self.offset + 1,
            ..self
        }
    }
}

#[derive(Default)]
pub(super) struct LazySeqs {
    slots: Vec<LazySeqState>,
    keep_retained: usize,
    pub(super) transductions: Transductions,
}

pub(super) struct Keep {
    pub(super) mapper: Value,
    pub(super) source: Value,
}

pub(super) enum LazySeqState {
    Thunk(Value),
    // Invocation and seq conversion are separate: if a nested thunk fails,
    // retrying the force need not rerun effects of the outer invocation.
    Returned(Value),
    Concat(Concat),
    Keep(Keep),
    Transduced(ProducerId),
    Ready(Value),
    Cell { head: Value, tail: Value },
    Chunk { items: Vec<Value>, tail: Value },
}

impl LazySeqs {
    pub(super) fn thunk(&mut self, thunk: Value) -> Result<Value, String> {
        self.add(LazySeqState::Thunk(thunk))
    }

    pub(super) fn concat(&mut self, concat: Concat) -> Result<Value, String> {
        self.add(LazySeqState::Concat(concat))
    }

    pub(super) fn cons(&mut self, head: Value, tail: Value) -> Result<Value, String> {
        debug_assert!(tail.is_lazy_sequence());
        self.add(LazySeqState::Cell { head, tail })
    }

    pub(super) fn keep(&mut self, keep: Keep) -> Result<Value, String> {
        self.add(LazySeqState::Keep(keep))
    }

    pub(super) fn keep_chunk(
        &mut self,
        id: LazySeqId,
        items: Vec<Value>,
        next: Option<Keep>,
    ) -> Result<(), String> {
        debug_assert!(!items.is_empty());
        if items.len() > MEMO_LIMIT - self.keep_retained {
            return Err(format!("Parenox keep memo limit ({MEMO_LIMIT}) exceeded"));
        }
        let tail = match next {
            Some(keep) => self.keep(keep)?,
            None => Value::Nil,
        };
        self.keep_retained += items.len();
        self.set(id, LazySeqState::Chunk { items, tail });
        Ok(())
    }

    pub(super) fn transduce(
        &mut self,
        transducer: Value,
        input: Option<Collection<Value>>,
    ) -> Result<(LazySeqId, ProducerId), String> {
        self.reserve_slot()?;
        let producer = self.transductions.create(transducer, input)?;
        Ok((self.push_slot(LazySeqState::Transduced(producer)), producer))
    }

    pub(super) fn transduced_chunk(
        &mut self,
        slot: LazySeqId,
        producer: ProducerId,
    ) -> Result<Value, String> {
        let buffered = self.transductions.buffered(producer);
        let done = self.transductions.done(producer);
        if buffered == 0 {
            debug_assert!(done);
            self.set(slot, LazySeqState::Ready(Value::Nil));
            return Ok(Value::Nil);
        }
        let len = buffered.min(CHUNK_SIZE);
        let tail = if buffered > len || !done {
            self.add(LazySeqState::Transduced(producer))?
        } else {
            Value::Nil
        };
        let items = self.transductions.take(producer, len);
        self.set(slot, LazySeqState::Chunk { items, tail });
        Ok(Value::LazySeq(slot))
    }

    fn add(&mut self, state: LazySeqState) -> Result<Value, String> {
        self.reserve_slot()?;
        Ok(Value::LazySeq(self.push_slot(state)))
    }

    fn reserve_slot(&mut self) -> Result<(), String> {
        if self.slots.len() == SEQUENCE_LIMIT {
            return Err(format!(
                "Parenox lazy sequence limit ({SEQUENCE_LIMIT}) exceeded"
            ));
        }
        self.slots
            .try_reserve(1)
            .map_err(|error| format!("Cannot store lazy sequence: {error}"))
    }

    fn push_slot(&mut self, state: LazySeqState) -> LazySeqId {
        let id = LazySeqId {
            slot: self.slots.len(),
            offset: 0,
        };
        self.slots.push(state);
        id
    }

    pub(super) fn state(&self, id: LazySeqId) -> &LazySeqState {
        &self.slots[id.slot]
    }

    pub(super) fn set(&mut self, id: LazySeqId, state: LazySeqState) {
        debug_assert_eq!(id.offset, 0);
        self.slots[id.slot] = state;
    }
}
