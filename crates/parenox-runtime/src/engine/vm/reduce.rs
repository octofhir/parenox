//! A suspended reduction owns its inputs while the dispatcher runs its callback.
use std::mem;
use std::sync::Arc;

use super::{Builtin, CallSite, Span, Value, pop};
use crate::engine::value::{Collection, Map};

pub(super) struct Reduction {
    pub(super) base: usize,
    pub(super) reducer: Value,
    path: Arc<str>,
    span: Span,
    items: Items,
    kv: bool,
    index: usize,
    state: State,
}

enum Items {
    Empty,
    Values(Collection<Value>),
    Indexed(Collection<Value>),
    Entries(Map),
}

enum State {
    Seed(Value),
    Empty,
    AfterEmptyCall,
    AfterStep,
}

pub(super) enum Step {
    Call(Vec<Value>),
    Done(Value),
}

impl Reduction {
    pub(super) fn new(
        builtin: Builtin,
        args: Vec<Value>,
        site: &CallSite<'_>,
        base: usize,
    ) -> Result<Self, String> {
        let kv = builtin == Builtin::ReduceKv;
        let name = if kv { "reduce-kv" } else { "reduce" };
        if !(args.len() == 3 || (!kv && args.len() == 2)) {
            return Err(format!(
                "Wrong number of args ({}) passed to: {name}",
                args.len()
            ));
        }
        let mut args = args.into_iter();
        let reducer = args.next().expect("reduce callback");
        let collection = args.next_back().expect("checked reduce arity");
        let initial = args.next();
        let items = match (kv, collection) {
            (_, Value::Nil) => Items::Empty,
            (false, Value::List(items) | Value::Vector(items) | Value::MapEntry(items)) => {
                Items::Values(items)
            }
            (true, Value::Map(map)) => Items::Entries(map),
            (true, Value::Vector(items)) => Items::Indexed(items),
            (false, _) => {
                return Err(
                    "Parenox reduce supports nil, lists and vectors, or map entries".into(),
                );
            }
            (true, _) => {
                return Err("Parenox reduce-kv supports nil, maps and vectors".into());
            }
        };
        let (index, state) = if let Some(initial) = initial {
            (0, State::Seed(initial))
        } else if let Items::Values(items) = &items
            && let Some(first) = items.items().first()
        {
            (1, State::Seed(first.clone()))
        } else {
            (0, State::Empty)
        };
        Ok(Self {
            base,
            reducer,
            path: site.path.into(),
            span: site.span,
            items,
            kv,
            index,
            state,
        })
    }

    pub(super) fn site(&self) -> CallSite<'_> {
        CallSite {
            path: &self.path,
            head: self.span,
            span: self.span,
            name: Some(if self.kv {
                "reduce-kv callback"
            } else {
                "reduce callback"
            }),
        }
    }

    pub(super) fn resume(&mut self, stack: &mut Vec<Value>) -> Step {
        let accumulator = match mem::replace(&mut self.state, State::AfterStep) {
            State::Seed(value) => value,
            State::Empty => {
                self.state = State::AfterEmptyCall;
                return Step::Call(Vec::new());
            }
            State::AfterEmptyCall => return Step::Done(pop(stack)),
            State::AfterStep => {
                let value = pop(stack);
                if value.is_reduced() {
                    return Step::Done(value.unreduced());
                }
                value
            }
        };
        let next = match &self.items {
            Items::Empty => None,
            Items::Values(items) => items.items().get(self.index).map(|value| (None, value)),
            Items::Indexed(items) => items
                .items()
                .get(self.index)
                .map(|value| (Some(Value::Integer(self.index as i64)), value)),
            Items::Entries(map) => map
                .items()
                .get(self.index)
                .map(|(key, value)| (Some(key.clone()), value)),
        };
        let Some((key, value)) = next else {
            return Step::Done(accumulator);
        };
        self.index += 1;
        Step::Call(match key {
            Some(key) => vec![accumulator, key, value.clone()],
            None => vec![accumulator, value.clone()],
        })
    }
}
