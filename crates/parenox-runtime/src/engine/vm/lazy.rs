//! A demand for a lazy map suspends while the ordinary VM dispatches its mapper.
use std::mem;
use std::sync::Arc;

use super::{Builtin, CallSite, CodeFrame, Deadline, RunError, Span, Value, apply::LazyCall, pop};
use crate::engine::{
    collection_ops::butlast_items,
    lazy::{LazyMapId, LazyMaps},
};

pub(super) enum Access {
    Item(usize),
    Seq(usize),
    Count,
    Empty,
    Rest,
    Last(Value),
    ButLast {
        prefix: Vec<Value>,
        last: Option<Value>,
    },
    Apply(LazyCall),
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
            Builtin::Rest => Self::Rest,
            Builtin::Last => Self::Last(Value::Nil),
            Builtin::ButLast => Self::ButLast {
                prefix: Vec::new(),
                last: None,
            },
            _ => unreachable!("builtin consumes a lazy map"),
        }
    }

    fn required(&self, id: LazyMapId, len: usize) -> usize {
        match self {
            Self::Item(skip) | Self::Seq(skip) => (id.offset() + skip + 1).min(len),
            Self::Empty | Self::Rest => (id.offset() + 1).min(len),
            Self::Count | Self::Last(_) | Self::ButLast { .. } => len,
            Self::Apply(call) => id.offset() + call.forced_tail,
        }
    }
}

pub(super) enum Completion {
    Value(Value),
    Apply(CodeFrame),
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
        maps: &mut LazyMaps,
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
            Access::Rest if id.offset() + 1 < len => Value::LazyMap(id.advance(1)),
            Access::Rest => super::stream::empty_list(),
            Access::Last(_) if id.offset() < len => maps
                .value(id.advance(len - id.offset() - 1))
                .expect("last item of realized map")
                .clone(),
            Access::Last(_) => Value::Nil,
            Access::ButLast { .. } => self.butlast::<TIMED>(maps, deadline)?,
            Access::Apply(call) => {
                return call
                    .prepare::<TIMED>(id, self.base, maps, &self.site(), deadline)
                    .map(Completion::Apply);
            }
        };
        Ok(Completion::Value(value))
    }

    fn butlast<const TIMED: bool>(
        &self,
        maps: &LazyMaps,
        deadline: Deadline,
    ) -> Result<Value, RunError> {
        let [prefix, tail] = maps.realized_tail(self.id);
        // An apply-rest view may have a strict prefix as well as a mapped
        // suffix. Drop only the final value across both slices.
        let slices = if let Some((_, rest)) = tail.split_last() {
            [prefix, rest]
        } else if let Some((_, rest)) = prefix.split_last() {
            [rest, &[]]
        } else {
            return Ok(Value::Nil);
        };
        if TIMED {
            deadline.check()?;
        }
        let mut items = Vec::new();
        items
            .try_reserve_exact(slices[0].len() + slices[1].len())
            .map_err(|error| self.error(format!("Cannot stage butlast result: {error}")))?;
        for slice in slices {
            if TIMED {
                for chunk in slice.chunks(usize::from(super::INSTRUCTIONS_PER_POLL)) {
                    deadline.check()?;
                    items.extend_from_slice(chunk);
                }
            } else {
                items.extend_from_slice(slice);
            }
        }
        butlast_items(items).map_err(|error| self.error(error))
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
