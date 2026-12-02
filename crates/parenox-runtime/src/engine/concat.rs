//! An immutable cursor over the operands of a deferred concat.
use std::sync::Arc;

use super::Value;

#[derive(Clone)]
pub(super) struct Concat {
    operands: Arc<[Value]>,
    index: usize,
    remainder: Option<Value>,
}

impl Concat {
    pub(super) fn new(args: Vec<Value>) -> Self {
        Self {
            operands: args.into(),
            index: 0,
            remainder: None,
        }
    }

    pub(super) fn current(&self) -> Option<&Value> {
        self.remainder
            .as_ref()
            .or_else(|| self.operands.get(self.index))
    }

    pub(super) fn advance(&self) -> Option<Self> {
        let index = self.index + 1;
        (index < self.operands.len()).then(|| Self {
            operands: self.operands.clone(),
            index,
            remainder: None,
        })
    }

    pub(super) fn tail(&self, rest: Value) -> Option<Self> {
        if matches!(rest, Value::Nil) {
            self.advance()
        } else {
            Some(Self {
                operands: self.operands.clone(),
                index: self.index,
                remainder: Some(rest),
            })
        }
    }
}
