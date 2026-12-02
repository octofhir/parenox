//! FIFO values over immutable, unchunked sequence storage.
use std::sync::Arc;

use super::{
    Value,
    value::{Collection, Map},
};

#[derive(Clone, Debug)]
pub(super) struct Queue {
    items: Collection<Value>,
    metadata: Option<Arc<Map>>,
    depth: u32,
}

impl PartialEq for Queue {
    fn eq(&self, other: &Self) -> bool {
        self.items() == other.items()
    }
}

impl Eq for Queue {}

impl Queue {
    fn new(items: Collection<Value>, metadata: Option<Arc<Map>>) -> Option<Self> {
        let depth = Map::checked_depth(items.depth(), metadata.as_deref())?;
        Some(Self {
            items,
            metadata,
            depth,
        })
    }

    pub(super) fn empty() -> Self {
        Self::new(empty_items(), None).expect("an empty queue fits")
    }

    pub(super) fn items(&self) -> &[Value] {
        self.items.items()
    }

    pub(super) fn depth(&self) -> usize {
        self.depth as usize
    }

    pub(super) fn metadata(&self) -> Option<&Map> {
        self.metadata.as_deref()
    }

    pub(super) fn with_metadata(&self, metadata: Option<&Map>) -> Option<Self> {
        Self::new(self.items.clone(), metadata.cloned().map(Arc::new))
    }

    pub(super) fn with_items(&self, items: Vec<Value>) -> Option<Self> {
        Self::new(Collection::sequence(items, false)?, self.metadata.clone())
    }

    pub(super) fn popped(&self) -> Self {
        let items = self.items.nonempty_suffix(1).unwrap_or_else(empty_items);
        Self::new(items, self.metadata.clone())
            .expect("queue suffix remains within the depth bound")
    }

    pub(super) fn seq(&self, skip: usize) -> Option<Value> {
        self.items.nonempty_suffix(skip).map(Value::List)
    }
}

fn empty_items() -> Collection<Value> {
    Collection::sequence(Vec::new(), false).expect("an empty sequence fits")
}
