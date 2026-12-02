//! The members own their environment; the environment only stores code,
//! external captures, and indices for references within the same group.
use std::sync::Arc;

use parenox_frontend::reader::MAX_NESTING_DEPTH;

use super::{Captures, Closure, Function, Prototype, Slot, Value};

#[derive(Debug)]
pub(super) struct GroupPrototype(pub(super) Vec<Prototype>);

#[derive(Debug)]
pub(super) struct Group {
    members: Vec<Member>,
    depth: usize,
}

#[derive(Debug)]
struct Member {
    function: Arc<Function>,
    captures: Vec<Capture>,
}

#[derive(Debug)]
enum Capture {
    External(Value),
    Peer(usize),
}

impl GroupPrototype {
    pub(super) fn instantiate(&self, mut load: impl FnMut(Slot) -> Value) -> Option<Vec<Value>> {
        let mut depth = 1;
        let mut members = Vec::with_capacity(self.0.len());
        for prototype in &self.0 {
            let mut captures = Vec::with_capacity(prototype.captures.len());
            for &slot in &prototype.captures {
                captures.push(match slot {
                    Slot::Peer(index) => Capture::Peer(index),
                    external => {
                        let value = load(external);
                        depth = depth.max(value.depth() + 1);
                        if depth > MAX_NESTING_DEPTH {
                            return None;
                        }
                        Capture::External(value)
                    }
                });
            }
            members.push(Member {
                function: prototype.function.clone(),
                captures,
            });
        }
        let group = Arc::new(Group { members, depth });
        Some(
            (0..group.members.len())
                .map(|index| group.load(index))
                .collect(),
        )
    }
}

impl Group {
    fn load(self: &Arc<Self>, index: usize) -> Value {
        Value::Closure(Arc::new(Closure {
            function: self.members[index].function.clone(),
            captures: Captures::Group {
                group: self.clone(),
                member: index,
            },
            depth: self.depth,
        }))
    }

    pub(super) fn capture(self: &Arc<Self>, member: usize, slot: usize) -> Value {
        match &self.members[member].captures[slot] {
            Capture::External(value) => value.clone(),
            Capture::Peer(index) => self.load(*index),
        }
    }
}
