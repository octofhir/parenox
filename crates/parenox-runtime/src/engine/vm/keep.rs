//! One input chunk of a keep producer, with no memo publication until all
//! callbacks in the chunk have returned successfully.
use super::Value;
use crate::engine::{
    lazy::{Keep, LazySeqId},
    value::Collection,
};

pub(super) struct Batch {
    pub(super) id: LazySeqId,
    mapper: Value,
    input: Collection<Value>,
    next: usize,
    end: usize,
    kept: Vec<Value>,
}

impl Batch {
    pub(super) fn new(id: LazySeqId, mapper: Value, input: Collection<Value>) -> Self {
        let end = input.chunk_end(0);
        Self {
            id,
            mapper,
            input,
            next: 0,
            end,
            kept: Vec::new(),
        }
    }

    pub(super) fn push(&mut self, value: Value) {
        if !matches!(value, Value::Nil) {
            self.kept.push(value);
        }
    }

    pub(super) fn next(&mut self) -> Option<(Value, Value)> {
        if self.next == self.end {
            return None;
        }
        let input = self.input.items()[self.next].clone();
        self.next += 1;
        Some((self.mapper.clone(), input))
    }

    pub(super) fn finish(self) -> (Vec<Value>, Option<Keep>) {
        let tail = self.input.nonempty_suffix(self.end).map(|items| Keep {
            mapper: self.mapper,
            source: Value::List(items),
        });
        (self.kept, tail)
    }
}
