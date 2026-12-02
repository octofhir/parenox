//! Stateful transducer iterators. Neither a reducing function handle nor a
//! deferred tail owns the iterator, so captures cannot form ownership cycles.
use std::collections::VecDeque;

use super::{Value, value::Collection};

const MAX_PRODUCERS: usize = 1024;
const MAX_EMISSIONS: usize = 256 * 1024;
pub(super) const CHUNK_SIZE: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ProducerId(u16);

impl ProducerId {
    fn index(self) -> usize {
        usize::from(self.0)
    }
}

#[derive(Default)]
pub(super) struct Transductions {
    producers: Vec<Producer>,
    active: Vec<ProducerId>,
    // Lifetime budget includes successful lookahead, queued values and memo,
    // even if an interrupted computation later discards a pending output.
    emitted: usize,
}

struct Producer {
    phase: Phase,
    input: Option<Collection<Value>>,
    index: usize,
    output: VecDeque<Value>,
}

enum Phase {
    Setup(Value),
    Step(Value),
    Complete(Value),
    Done,
    Failed,
}

#[derive(Clone, Copy)]
pub(super) enum Callback {
    Setup,
    Step,
    Complete,
}

pub(super) enum Action {
    Call {
        callback: Callback,
        function: Value,
        args: Vec<Value>,
    },
    Ready,
}

impl Transductions {
    pub(super) fn create(
        &mut self,
        transducer: Value,
        input: Option<Collection<Value>>,
    ) -> Result<ProducerId, String> {
        let index = self.producers.len();
        if index == MAX_PRODUCERS {
            return Err(format!(
                "Parenox sequence producer limit ({MAX_PRODUCERS}) exceeded"
            ));
        }
        self.producers
            .try_reserve(1)
            .map_err(|error| format!("Cannot store sequence producer: {error}"))?;
        self.producers.push(Producer {
            phase: Phase::Setup(transducer),
            input,
            index: 0,
            output: VecDeque::new(),
        });
        Ok(ProducerId(
            index.try_into().expect("producer limit fits u16"),
        ))
    }

    pub(super) fn next(&mut self, id: ProducerId, goal: usize) -> Result<Action, String> {
        if self.active.contains(&id) {
            return Err("Parenox recursive sequence realization is unsupported".into());
        }
        let producer = &mut self.producers[id.index()];
        let (callback, function, args) = match &producer.phase {
            Phase::Setup(transducer) => (
                Callback::Setup,
                transducer.clone(),
                vec![Value::Builtin(super::Builtin::SequenceSink(id))],
            ),
            Phase::Complete(reducer) => (Callback::Complete, reducer.clone(), vec![Value::Nil]),
            Phase::Step(_) if producer.output.len() >= goal => return Ok(Action::Ready),
            Phase::Step(reducer) => {
                if let Some(input) = producer
                    .input
                    .as_ref()
                    .and_then(|input| input.items().get(producer.index))
                {
                    producer.index += 1;
                    (
                        Callback::Step,
                        reducer.clone(),
                        vec![Value::Nil, input.clone()],
                    )
                } else {
                    let reducer = reducer.clone();
                    producer.phase = Phase::Complete(reducer.clone());
                    (Callback::Complete, reducer, vec![Value::Nil])
                }
            }
            Phase::Done => return Ok(Action::Ready),
            Phase::Failed => return Err("Parenox cannot resume a failed sequence producer".into()),
        };
        self.active.push(id);
        Ok(Action::Call {
            callback,
            function,
            args,
        })
    }

    pub(super) fn returned(
        &mut self,
        id: ProducerId,
        callback: Callback,
        result: Value,
    ) -> Result<(), String> {
        let producer = &mut self.producers[id.index()];
        match callback {
            Callback::Setup => {
                if !matches!(result, Value::Closure(_) | Value::Builtin(_)) {
                    return Err(
                        "Parenox sequence transducer must return a supported function".into(),
                    );
                }
                producer.phase = Phase::Step(result);
            }
            Callback::Step if result.is_reduced() => {
                let Phase::Step(reducer) = &producer.phase else {
                    unreachable!("step callback")
                };
                producer.phase = Phase::Complete(reducer.clone());
                producer.input = None;
            }
            Callback::Step => {}
            Callback::Complete => {
                producer.phase = Phase::Done;
                producer.input = None;
            }
        }
        let active = self.active.pop();
        debug_assert_eq!(active, Some(id));
        Ok(())
    }

    pub(super) fn reduce(&mut self, id: ProducerId, args: Vec<Value>) -> Result<Value, String> {
        if self.active.last() != Some(&id) && !self.active.contains(&id) {
            return Err(
                "Parenox sequence reducing function cannot be called outside its active producer"
                    .into(),
            );
        }
        let mut args = args.into_iter();
        match args.len() {
            0 => Ok(Value::Nil),
            1 => Ok(args.next().expect("completion argument")),
            2 => {
                if self.emitted == MAX_EMISSIONS {
                    return Err(format!(
                        "Parenox sequence emission limit ({MAX_EMISSIONS}) exceeded"
                    ));
                }
                let output = &mut self.producers[id.index()].output;
                output
                    .try_reserve(1)
                    .map_err(|error| format!("Cannot buffer sequence output: {error}"))?;
                output.push_back(args.next_back().expect("step data"));
                self.emitted += 1;
                Ok(args.next().expect("step accumulator"))
            }
            count => Err(format!(
                "Wrong number of args ({count}) passed to: sequence reducing function"
            )),
        }
    }

    pub(super) fn buffered(&self, id: ProducerId) -> usize {
        self.producers[id.index()].output.len()
    }

    pub(super) fn done(&self, id: ProducerId) -> bool {
        matches!(self.producers[id.index()].phase, Phase::Done)
    }

    pub(super) fn take(&mut self, id: ProducerId, len: usize) -> Vec<Value> {
        self.producers[id.index()].output.drain(..len).collect()
    }

    pub(super) fn abort_active(&mut self) {
        for id in self.active.drain(..) {
            let producer = &mut self.producers[id.index()];
            producer.phase = Phase::Failed;
            producer.input = None;
            producer.output = VecDeque::new();
        }
    }
}
