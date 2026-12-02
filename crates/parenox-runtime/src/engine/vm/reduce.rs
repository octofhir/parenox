//! A suspended reduction owns its inputs while the dispatcher runs its callback.
use std::mem;
use std::sync::Arc;

use super::{CallSite, Span, Value, pop};
use crate::engine::value::Collection;

pub(super) struct Reduction {
    pub(super) base: usize,
    pub(super) reducer: Value,
    path: Arc<str>,
    span: Span,
    items: Option<Collection<Value>>,
    index: usize,
    state: State,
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
    pub(super) fn new(args: Vec<Value>, site: &CallSite<'_>, base: usize) -> Result<Self, String> {
        if !matches!(args.len(), 2 | 3) {
            return Err(format!(
                "Wrong number of args ({}) passed to: reduce",
                args.len()
            ));
        }
        let mut args = args.into_iter();
        let reducer = args.next().expect("reduce callback");
        let (initial, collection) = match (args.next(), args.next()) {
            (Some(initial), Some(collection)) => (Some(initial), collection),
            (Some(collection), None) => (None, collection),
            _ => unreachable!("checked reduce arity"),
        };
        let items = match collection {
            Value::Nil => None,
            Value::List(items) | Value::Vector(items) => Some(items),
            _ => return Err("Parenox reduce supports nil, lists and vectors".into()),
        };
        let (index, state) = if let Some(initial) = initial {
            (0, State::Seed(initial))
        } else if let Some(first) = items.as_ref().and_then(|items| items.items().first()) {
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
            index,
            state,
        })
    }

    pub(super) fn site(&self) -> CallSite<'_> {
        CallSite {
            path: &self.path,
            head: self.span,
            span: self.span,
            name: Some("reduce callback"),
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
        match self
            .items
            .as_ref()
            .and_then(|items| items.items().get(self.index))
        {
            Some(item) => {
                self.index += 1;
                Step::Call(vec![accumulator, item.clone()])
            }
            None => Step::Done(accumulator),
        }
    }
}
