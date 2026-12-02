//! A demand for a lazy map suspends while the ordinary VM dispatches its mapper.
use std::mem;
use std::sync::Arc;

use super::{Builtin, CallSite, Deadline, RunError, Span, Value, apply, pop};
use crate::engine::lazy::{LazyMapId, LazyMaps};

pub(super) enum Access {
    Item(usize),
    Seq(usize),
    Count,
    Empty,
    Apply { target: Value, prefix: Vec<Value> },
}

impl Access {
    pub(super) fn primitive(builtin: Builtin) -> Self {
        match builtin {
            Builtin::First => Self::Item(0),
            Builtin::Second => Self::Item(1),
            Builtin::Seq => Self::Seq(0),
            Builtin::Next => Self::Seq(1),
            Builtin::Nnext => Self::Seq(2),
            Builtin::Count => Self::Count,
            Builtin::IsEmpty => Self::Empty,
            _ => unreachable!("builtin consumes a lazy map"),
        }
    }

    fn required(&self, id: LazyMapId, len: usize) -> usize {
        match self {
            Self::Item(skip) | Self::Seq(skip) => (id.offset() + skip + 1).min(len),
            Self::Empty => (id.offset() + 1).min(len),
            Self::Count | Self::Apply { .. } => len,
        }
    }
}

pub(super) enum Completion {
    Value(Value),
    Apply { target: Value, args: Vec<Value> },
}

pub(super) enum DemandStep {
    Call { mapper: Value, input: Value },
    Complete(Completion),
}

pub(super) struct Demand {
    pub(super) id: LazyMapId,
    pub(super) base: usize,
    pub(super) entered: bool,
    path: Arc<str>,
    span: Span,
    access: Option<Access>,
    goal: usize,
    index: usize,
    batch_end: usize,
    pending: Vec<Value>,
    waiting: bool,
}

impl Demand {
    pub(super) fn new(
        id: LazyMapId,
        access: Access,
        site: &CallSite<'_>,
        base: usize,
        maps: &LazyMaps,
    ) -> Self {
        let len = maps.len(id);
        let realized = maps.realized_len(id);
        let required = access.required(id, len);
        let goal = if required > realized {
            // required is exclusive and is past an existing input index.
            maps.batch_end(id, required - 1)
        } else {
            required
        };
        Self {
            id,
            base,
            entered: false,
            path: site.path.into(),
            span: site.span,
            access: Some(access),
            goal,
            index: realized,
            batch_end: realized,
            pending: Vec::new(),
            waiting: false,
        }
    }

    pub(super) fn site(&self) -> CallSite<'_> {
        CallSite {
            path: &self.path,
            head: self.span,
            span: self.span,
            name: Some("lazy map mapper"),
        }
    }

    pub(super) fn error(&self, message: impl Into<String>) -> RunError {
        self.site().error(self.span, message.into())
    }

    pub(super) fn ready(&self, maps: &LazyMaps) -> bool {
        maps.realized_len(self.id) >= self.goal
    }

    pub(super) fn complete<const TIMED: bool>(
        &mut self,
        maps: &LazyMaps,
        deadline: Deadline,
    ) -> Result<Completion, RunError> {
        let id = self.id;
        let len = maps.len(id);
        let value = match self.access.take().expect("one completion") {
            Access::Item(skip) => maps.value(id.advance(skip)).cloned().unwrap_or(Value::Nil),
            Access::Seq(skip) => {
                let tail = id.advance(skip);
                if tail.offset() < len {
                    Value::LazyMap(tail)
                } else {
                    Value::Nil
                }
            }
            Access::Count => Value::Integer((len - id.offset()) as i64),
            Access::Empty => Value::Bool(id.offset() == len),
            Access::Apply { target, prefix } => {
                let args =
                    apply::append::<TIMED>(prefix, maps.realized_tail(id), &self.site(), deadline)?;
                return Ok(Completion::Apply { target, args });
            }
        };
        Ok(Completion::Value(value))
    }

    pub(super) fn resume<const TIMED: bool>(
        &mut self,
        stack: &mut Vec<Value>,
        maps: &mut LazyMaps,
        deadline: Deadline,
    ) -> Result<DemandStep, RunError> {
        if self.waiting {
            self.waiting = false;
            self.pending.push(pop(stack));
            if self.index == self.batch_end {
                if TIMED {
                    deadline.check()?;
                }
                // Follow the JVM's chunk boundaries. No partial chunk goes
                // into the memo if its mapper fails or the run times out.
                maps.push_batch(self.id, mem::take(&mut self.pending))
                    .map_err(|error| self.error(error))?;
            }
        }
        if self.ready(maps) {
            return self
                .complete::<TIMED>(maps, deadline)
                .map(DemandStep::Complete);
        }
        if self.index == self.batch_end {
            self.batch_end = maps.batch_end(self.id, self.index);
        }
        let (mapper, input) = maps
            .pending_at(self.id, self.index)
            .expect("demand at an unrealized index");
        self.index += 1;
        self.waiting = true;
        Ok(DemandStep::Call { mapper, input })
    }
}
