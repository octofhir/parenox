//! The transducer and reducing function both run through ordinary VM calls.
use std::sync::Arc;

use super::{CallSite, Deadline, Engine, RunError, Span, Value, pop, stream};
use crate::engine::{
    lazy::{LazySeqId, LazySeqState},
    sequence::{Action, CHUNK_SIZE, Callback, ProducerId},
};

pub(super) enum Output {
    Probe,
    Chunk,
}

pub(super) enum Step {
    Call { function: Value, args: Vec<Value> },
    Done(Value),
}

pub(super) struct Demand {
    pub(super) base: usize,
    path: Arc<str>,
    span: Span,
    slot: LazySeqId,
    producer: ProducerId,
    output: Output,
    pending: Option<Callback>,
}

impl Demand {
    pub(super) fn new(
        slot: LazySeqId,
        producer: ProducerId,
        output: Output,
        site: &CallSite<'_>,
        base: usize,
    ) -> Self {
        Self {
            base,
            path: site.path.into(),
            span: site.span,
            slot,
            producer,
            output,
            pending: None,
        }
    }

    pub(super) fn site(&self) -> CallSite<'_> {
        CallSite {
            path: &self.path,
            head: self.span,
            span: self.span,
            name: Some("sequence transducer"),
        }
    }

    pub(super) fn resume<const TIMED: bool>(
        &mut self,
        stack: &mut Vec<Value>,
        engine: &mut Engine,
        deadline: Deadline,
    ) -> Result<Step, RunError> {
        if TIMED {
            // Before publishing a callback's effects to the producer, before
            // scheduling any follow-up, and before publishing a memo chunk.
            deadline.check()?;
        }
        let producer = self.producer;
        let result = if let Some(callback) = self.pending.take() {
            engine
                .lazy_seqs
                .transductions
                .returned(producer, callback, pop(stack))
        } else {
            Ok(())
        };
        result.map_err(|message| self.site().error(self.span, message))?;
        let goal = match self.output {
            Output::Probe => 1,
            Output::Chunk => CHUNK_SIZE + 1,
        };
        match engine
            .lazy_seqs
            .transductions
            .next(producer, goal)
            .map_err(|message| self.site().error(self.span, message))?
        {
            Action::Call {
                callback,
                function,
                args,
            } => {
                self.pending = Some(callback);
                Ok(Step::Call { function, args })
            }
            Action::Ready => {
                let value = match self.output {
                    Output::Probe if engine.lazy_seqs.transductions.buffered(producer) == 0 => {
                        engine
                            .lazy_seqs
                            .set(self.slot, LazySeqState::Ready(Value::Nil));
                        stream::empty_list()
                    }
                    Output::Probe => Value::LazySeq(self.slot),
                    Output::Chunk => engine
                        .lazy_seqs
                        .transduced_chunk(self.slot, producer)
                        .map_err(|message| self.site().error(self.span, message))?,
                };
                Ok(Step::Done(value))
            }
        }
    }
}
