//! Lower small, pure Long loops once instead of resolving calls and locals
//! on every iteration. Other loops still use the ordinary evaluator.
use parenox_frontend::reader::{Form, Kind, Span};

use super::{Evaluation, RunError, Value, core};
use core::IntegerBinary;

// Keep compilation and the work between timeout polls small. A program
// outside the fast path doesn't need to know about this limit.
const MAX_OPS: usize = 64;

#[derive(Clone, Copy)]
enum Op {
    Literal(i64),
    Load(usize),
    Arithmetic(IntegerBinary, Span),
    Negate(Span),
    Inc(Span),
    UnlessLess(usize),
    UnlessEqual(usize),
    Rebind,
    Return,
}

pub(super) struct LongLoop {
    instructions: Vec<Op>,
    locals: Vec<i64>,
}

impl LongLoop {
    pub(super) fn run(mut self, eval: &Evaluation<'_, '_, '_>) -> Result<Value, RunError> {
        let mut stack = Vec::with_capacity(self.instructions.len());
        eval.deadline.check()?;
        let mut pc = 0;
        loop {
            let op = self.instructions[pc];
            pc += 1;
            match op {
                Op::Literal(value) => stack.push(value),
                Op::Load(index) => stack.push(self.locals[index]),
                Op::Arithmetic(operation, span) => {
                    let right = stack.pop().expect("right arithmetic operand");
                    let left = stack.last_mut().expect("left arithmetic operand");
                    *left = operation
                        .checked(*left, right)
                        .ok_or_else(|| eval.error(span, core::overflow()))?;
                }
                Op::Negate(span) => {
                    let value = stack.last_mut().expect("negation operand");
                    *value = value
                        .checked_neg()
                        .ok_or_else(|| eval.error(span, core::overflow()))?;
                }
                Op::Inc(span) => {
                    let value = stack.last_mut().expect("inc operand");
                    *value = value
                        .checked_add(1)
                        .ok_or_else(|| eval.error(span, core::overflow()))?;
                }
                Op::UnlessLess(target) | Op::UnlessEqual(target) => {
                    let right = stack.pop().expect("right comparison operand");
                    let left = stack.pop().expect("left comparison operand");
                    let passed = match op {
                        Op::UnlessLess(_) => left < right,
                        _ => left == right,
                    };
                    if !passed {
                        pc = target;
                    }
                }
                Op::Rebind => {
                    self.locals.copy_from_slice(&stack);
                    stack.clear();
                    eval.deadline.check()?;
                    pc = 0;
                }
                Op::Return => return Ok(Value::Integer(stack.pop().expect("loop result"))),
            }
        }
    }
}

pub(super) fn compile<'a>(
    eval: &Evaluation<'a, '_, '_>,
    locals_start: usize,
    body: &'a [Form],
) -> Option<LongLoop> {
    let active = &eval.locals[locals_start..];
    let [tail] = body else {
        return None;
    };
    if active.len() >= MAX_OPS || !matches!(tail.kind, Kind::List(_)) {
        return None;
    }
    let locals = active
        .iter()
        .map(|(_, value)| match value {
            Value::Integer(value) => Some(*value),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    let mut compiler = Compiler {
        eval,
        active,
        instructions: Vec::new(),
    };
    compiler.tail(tail)?;
    // A one-shot expression gets no benefit from lowering.
    if !compiler
        .instructions
        .iter()
        .any(|op| matches!(op, Op::Rebind))
    {
        return None;
    }
    Some(LongLoop {
        instructions: compiler.instructions,
        locals,
    })
}

struct Compiler<'e, 'a, 's, 'l> {
    eval: &'e Evaluation<'a, 's, 'l>,
    active: &'e [(&'a str, Value)],
    instructions: Vec<Op>,
}

impl<'a> Compiler<'_, 'a, '_, '_> {
    fn emit(&mut self, op: Op) -> Option<usize> {
        let index = self.instructions.len();
        if index == MAX_OPS {
            return None;
        }
        self.instructions.push(op);
        Some(index)
    }

    fn tail(&mut self, form: &'a Form) -> Option<()> {
        match call(form) {
            Some(("if", [test, yes, no])) => {
                let (operator, [left, right]) = call(test)? else {
                    return None;
                };
                let branch_op = match self.eval.core_name(operator)? {
                    "<" => Op::UnlessLess,
                    "=" => Op::UnlessEqual,
                    _ => return None,
                };
                self.integer(left)?;
                self.integer(right)?;
                let branch = self.emit(branch_op(0))?;
                self.tail(yes)?;
                self.instructions[branch] = branch_op(self.instructions.len());
                self.tail(no)?;
            }
            Some(("recur", arguments)) if arguments.len() == self.active.len() => {
                for arg in arguments {
                    self.integer(arg)?;
                }
                self.emit(Op::Rebind)?;
            }
            _ => {
                self.integer(form)?;
                self.emit(Op::Return)?;
            }
        }
        Some(())
    }

    fn integer(&mut self, form: &'a Form) -> Option<()> {
        let op = match &form.kind {
            Kind::Symbol(symbol) => {
                Op::Load(self.active.iter().rposition(|(name, _)| *name == symbol)?)
            }
            Kind::Number => match self.eval.scalar(form).ok()? {
                Value::Integer(value) => Op::Literal(value),
                _ => return None,
            },
            Kind::List(_) => {
                let (operator, args) = call(form)?;
                match (self.eval.core_name(operator)?, args) {
                    ("inc", [value]) => {
                        self.integer(value)?;
                        Op::Inc(form.span)
                    }
                    ("-", [value]) => {
                        self.integer(value)?;
                        Op::Negate(form.span)
                    }
                    (name, [left, right]) => {
                        let operation = IntegerBinary::named(name)?;
                        self.integer(left)?;
                        self.integer(right)?;
                        Op::Arithmetic(operation, form.span)
                    }
                    _ => return None,
                }
            }
            _ => return None,
        };
        self.emit(op)?;
        Some(())
    }
}

fn call(form: &Form) -> Option<(&str, &[Form])> {
    let Kind::List(items) = &form.kind else {
        return None;
    };
    let (head, args) = items.split_first()?;
    let Kind::Symbol(operator) = &head.kind else {
        return None;
    };
    Some((operator, args))
}
