//! A suspended traversal owns its inputs while the dispatcher runs its callback.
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
    callback: &'static str,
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
    PredicateStart,
    AfterPredicate,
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
        let (name, callback, arity_ok) = match builtin {
            Builtin::Reduce => ("reduce", "reduce callback", matches!(args.len(), 2 | 3)),
            Builtin::ReduceKv => ("reduce-kv", "reduce-kv callback", args.len() == 3),
            Builtin::Every => ("every?", "every? predicate", args.len() == 2),
            _ => unreachable!("builtin with a traversal callback"),
        };
        if !arity_ok {
            return Err(format!(
                "Wrong number of args ({}) passed to: {name}",
                args.len()
            ));
        }
        let mut args = args.into_iter();
        let reducer = args.next().expect("traversal callback");
        let collection = args.next_back().expect("checked traversal arity");
        let initial = args.next();
        let items = match (builtin, collection) {
            (_, Value::Nil) => Items::Empty,
            (
                Builtin::Reduce | Builtin::Every,
                Value::List(items) | Value::Vector(items) | Value::MapEntry(items),
            ) => Items::Values(items),
            (Builtin::ReduceKv | Builtin::Every, Value::Map(map)) => Items::Entries(map),
            (Builtin::ReduceKv, Value::Vector(items)) => Items::Indexed(items),
            (Builtin::Reduce, _) => {
                return Err(
                    "Parenox reduce supports nil, lists and vectors, or map entries".into(),
                );
            }
            (Builtin::ReduceKv, _) => {
                return Err("Parenox reduce-kv supports nil, maps and vectors".into());
            }
            (Builtin::Every, _) => {
                return Err(
                    "Parenox every? supports nil, lists, vectors, map entries and maps".into(),
                );
            }
            _ => unreachable!("builtin with a traversal callback"),
        };
        let (index, state) = if builtin == Builtin::Every {
            (0, State::PredicateStart)
        } else if let Some(initial) = initial {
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
            callback,
            index,
            state,
        })
    }

    pub(super) fn site(&self) -> CallSite<'_> {
        CallSite {
            path: &self.path,
            head: self.span,
            span: self.span,
            name: Some(self.callback),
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
            State::PredicateStart => return self.predicate_step(),
            State::AfterPredicate => {
                if !pop(stack).truthy() {
                    return Step::Done(Value::Bool(false));
                }
                return self.predicate_step();
            }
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
    fn predicate_step(&mut self) -> Step {
        let item = match &self.items {
            Items::Empty => None,
            Items::Values(items) => items.items().get(self.index).cloned(),
            Items::Entries(map) => map.items().get(self.index).map(|(key, value)| {
                Value::map_entry(key.clone(), value.clone())
                    .expect("map entries fit within the depth of their source map")
            }),
            Items::Indexed(_) => unreachable!("predicate does not use indexed key/value steps"),
        };
        let Some(item) = item else {
            return Step::Done(Value::Bool(true));
        };
        self.state = State::AfterPredicate;
        self.index += 1;
        Step::Call(vec![item])
    }
}
