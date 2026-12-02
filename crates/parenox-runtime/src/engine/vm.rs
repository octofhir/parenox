//! In-process VM for compiled function bodies.
mod compiler;

use std::fmt;
use std::io::Write;
use std::sync::Arc;

use parenox_frontend::reader::{MAX_NESTING_DEPTH, Span};

use super::{
    Builtin, Deadline, Engine, Evaluation, Phase, RunError, ScriptBindings, Value, check_map_key,
    finish_map,
};

pub(super) use compiler::compile;

const MAX_FRAMES: usize = 1024;
const INSTRUCTIONS_PER_POLL: u8 = 128;

#[derive(Clone, Copy, Debug)]
enum Slot {
    Local(usize),
    Capture(usize),
    This,
}

#[derive(Debug)]
struct Prototype {
    function: Arc<Function>,
    captures: Vec<Slot>,
}

#[derive(Clone, Copy, Debug)]
enum Arity {
    Fixed(usize),
    Variadic(usize),
}

impl Arity {
    fn slots(self) -> usize {
        match self {
            Self::Fixed(required) => required,
            Self::Variadic(required) => required + 1,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Method {
    arity: Arity,
    entry: usize,
}

#[derive(Debug)]
struct Function {
    name: Arc<str>,
    path: Arc<str>,
    first: Method,
    overloads: Vec<Method>,
    code: Vec<Instruction>,
}

impl Function {
    fn select(&self, count: usize) -> Option<Method> {
        let mut variadic = None;
        for method in std::iter::once(self.first).chain(self.overloads.iter().copied()) {
            match method.arity {
                Arity::Fixed(required) if count == required => return Some(method),
                Arity::Variadic(required) if count >= required => variadic = Some(method),
                _ => {}
            }
        }
        variadic
    }
}

#[derive(Debug)]
pub(super) struct Closure {
    function: Arc<Function>,
    captures: Vec<Value>,
    pub(super) depth: usize,
}

impl PartialEq for Closure {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Eq for Closure {}

impl fmt::Display for Closure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#<function {}>", self.function.name)
    }
}

impl Prototype {
    fn instantiate(&self, load: impl FnMut(Slot) -> Value) -> Option<Value> {
        let captures: Vec<_> = self.captures.iter().copied().map(load).collect();
        let depth = 1 + captures.iter().map(Value::depth).max().unwrap_or(0);
        (depth <= MAX_NESTING_DEPTH).then(|| {
            Value::Closure(Arc::new(Closure {
                function: self.function.clone(),
                captures,
                depth,
            }))
        })
    }
}

#[derive(Debug)]
struct Instruction {
    op: Op,
    span: Span,
}

#[derive(Debug)]
enum Op {
    Constant(Value),
    Load(Slot),
    Global(Arc<str>, Arc<str>),
    Bind,
    Leave(usize),
    Pop,
    Dup,
    Jump(usize),
    JumpIf {
        test: bool,
        target: usize,
    },
    Vector(usize),
    CheckMapKey,
    Map(usize),
    Closure(Prototype),
    Builtin(Builtin, usize),
    Call {
        count: usize,
        name: Option<Arc<str>>,
        head: Span,
    },
    Recur(usize),
    Return,
}

struct Frame {
    closure: Arc<Closure>,
    pc: usize,
    entry: usize,
    base: usize,
    locals: Vec<Value>,
}

impl Frame {
    fn new(closure: Arc<Closure>, mut locals: Vec<Value>, base: usize) -> Result<Self, String> {
        let method = closure.function.select(locals.len()).ok_or_else(|| {
            format!(
                "Wrong number of args ({}) passed to: {}",
                locals.len(),
                closure.function.name
            )
        })?;
        if let Arity::Variadic(required) = method.arity {
            let rest = locals.split_off(required);
            locals.push(if rest.is_empty() {
                Value::Nil
            } else {
                Value::list(rest).ok_or_else(nesting_limit)?
            });
        }
        Ok(Self {
            closure,
            pc: method.entry,
            entry: method.entry,
            base,
            locals,
        })
    }

    fn load(&self, slot: Slot) -> Value {
        match slot {
            Slot::Local(index) => self.locals[index].clone(),
            Slot::Capture(index) => self.closure.captures[index].clone(),
            Slot::This => Value::Closure(self.closure.clone()),
        }
    }
}

pub(super) fn call(
    eval: &mut Evaluation<'_, '_, '_>,
    target: Value,
    args: Vec<Value>,
    head: Span,
    span: Span,
    name: Option<&str>,
) -> Result<Value, RunError> {
    match target {
        Value::Closure(closure) => {
            let frame = Frame::new(closure, args, 0).map_err(|error| eval.error(span, error))?;
            run(
                eval.engine,
                eval.script.as_ref().map(|script| script.bindings),
                eval.output,
                eval.deadline,
                frame,
            )
        }
        Value::Builtin(builtin) => {
            if writes_output(builtin) {
                eval.deadline.check()?;
            }
            builtin
                .apply(&args, eval.output)
                .map_err(|error| eval.error(span, error))
        }
        _ => Err(eval.error(head, not_callable(name))),
    }
}

pub(super) fn call_main(
    engine: &Engine,
    bindings: &ScriptBindings,
    output: &mut dyn Write,
    deadline: Deadline,
    closure: Arc<Closure>,
    args: Vec<Value>,
) -> Result<(), RunError> {
    let path = closure.function.path.clone();
    let frame = Frame::new(closure, args, 0)
        .map_err(|error| RunError::new(Phase::Execution, error).at_file(path.to_string(), None))?;
    run(engine, Some(bindings), output, deadline, frame)?;
    deadline.check()
}

fn run(
    engine: &Engine,
    bindings: Option<&ScriptBindings>,
    output: &mut dyn Write,
    deadline: Deadline,
    entry: Frame,
) -> Result<Value, RunError> {
    // Specialize once per VM entry, not once per instruction: the untimed
    // loop does not maintain a counter or branch on deadline checks.
    if deadline.budget.is_some() {
        deadline.check()?;
        let value = run_instructions::<true>(engine, bindings, output, deadline, entry)?;
        deadline.check()?;
        Ok(value)
    } else {
        run_instructions::<false>(engine, bindings, output, deadline, entry)
    }
}

fn run_instructions<const TIMED: bool>(
    engine: &Engine,
    bindings: Option<&ScriptBindings>,
    output: &mut dyn Write,
    deadline: Deadline,
    entry: Frame,
) -> Result<Value, RunError> {
    let mut frames = vec![entry];
    let mut stack = Vec::new();
    let mut remaining = INSTRUCTIONS_PER_POLL;
    loop {
        if TIMED {
            if remaining == 0 {
                deadline.check()?;
                remaining = INSTRUCTIONS_PER_POLL;
            }
            remaining -= 1;
        }
        let depth = frames.len();
        let frame = frames.last_mut().expect("active frame");
        let function = &frame.closure.function;
        let instruction = &function.code[frame.pc];
        let error = |message: String| error_at(function, instruction.span, message);
        frame.pc += 1;
        match &instruction.op {
            Op::Constant(value) => stack.push(value.clone()),
            Op::Load(slot) => stack.push(frame.load(*slot)),
            Op::Global(namespace, name) => {
                let value = engine
                    .resolve_global(namespace, name, bindings)
                    .ok_or_else(|| {
                        error(format!("Unable to resolve symbol: {namespace}/{name}"))
                    })?;
                stack.push(value.clone());
            }
            Op::Bind => frame.locals.push(pop(&mut stack)),
            Op::Leave(count) => frame.locals.truncate(frame.locals.len() - count),
            Op::Pop => {
                pop(&mut stack);
            }
            Op::Dup => stack.push(stack.last().expect("stack operand").clone()),
            Op::Jump(target) => frame.pc = *target,
            Op::JumpIf { test, target } => {
                if pop(&mut stack).truthy() == *test {
                    frame.pc = *target;
                }
            }
            Op::Vector(count) => {
                let items = take(&mut stack, *count);
                stack.push(Value::vector(items).ok_or_else(|| error(nesting_limit()))?);
            }
            Op::CheckMapKey => check_map_key(&stack[stack.len() - 2]).map_err(error)?,
            Op::Map(count) => {
                let items = take(&mut stack, 2 * count);
                let mut items = items.into_iter();
                let pairs = std::iter::from_fn(|| Some((items.next()?, items.next()?)));
                stack.push(finish_map(pairs.collect()).map_err(error)?);
            }
            Op::Closure(prototype) => stack.push(
                prototype
                    .instantiate(|slot| frame.load(slot))
                    .ok_or_else(|| error(nesting_limit()))?,
            ),
            Op::Builtin(builtin, count) => {
                if TIMED && writes_output(*builtin) {
                    deadline.check()?;
                }
                let args_start = stack.len() - count;
                let result = builtin.apply(&stack[args_start..], output).map_err(error)?;
                stack.truncate(args_start);
                stack.push(result);
            }
            Op::Call { count, name, head } => {
                let args = take(&mut stack, *count);
                match pop(&mut stack) {
                    Value::Closure(closure) => {
                        if depth == MAX_FRAMES {
                            return Err(error(format!(
                                "Parenox call depth limit ({MAX_FRAMES}) exceeded"
                            )));
                        }
                        let next = Frame::new(closure, args, stack.len()).map_err(error)?;
                        frames.push(next);
                    }
                    Value::Builtin(builtin) => {
                        if TIMED && writes_output(builtin) {
                            deadline.check()?;
                        }
                        stack.push(builtin.apply(&args, output).map_err(error)?);
                    }
                    _ => return Err(error_at(function, *head, not_callable(name.as_deref()))),
                }
            }
            Op::Recur(arity) => {
                debug_assert_eq!(stack.len(), frame.base + arity);
                frame.locals.clear();
                frame.locals.extend(stack.drain(frame.base..));
                frame.pc = frame.entry;
            }
            Op::Return => {
                debug_assert_eq!(stack.len(), frame.base + 1);
                frames.pop();
                if frames.is_empty() {
                    return Ok(pop(&mut stack));
                }
            }
        }
    }
}

fn writes_output(builtin: Builtin) -> bool {
    matches!(builtin, Builtin::Println | Builtin::Prn)
}

fn take(stack: &mut Vec<Value>, count: usize) -> Vec<Value> {
    stack.split_off(stack.len() - count)
}

fn pop(stack: &mut Vec<Value>) -> Value {
    stack.pop().expect("stack operand")
}

fn error_at(function: &Function, span: Span, message: String) -> RunError {
    RunError::new(Phase::Execution, message).at_file(function.path.to_string(), Some(span))
}

fn not_callable(name: Option<&str>) -> String {
    name.map_or_else(
        || "Parenox call target is not a supported function".into(),
        |name| format!("Parenox cannot call {name} here: value is not a supported function"),
    )
}

fn nesting_limit() -> String {
    "Parenox value nesting limit exceeded".into()
}
