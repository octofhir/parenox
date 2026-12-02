//! In-process VM for compiled function bodies.
mod apply;
mod compiler;
mod complement;
mod keep;
mod lazy;
mod letfn;
mod reduce;
mod sequence;
mod stream;

use std::fmt;
use std::io::Write;
use std::sync::Arc;

use parenox_frontend::reader::{MAX_NESTING_DEPTH, Span};

use super::{
    Builtin, Deadline, Engine, Evaluation, Phase, RunError, ScriptBindings, Value, bindings::Shape,
    check_map_key, concat::Concat, finish_map, sets::Set,
};

pub(super) use compiler::{bind_letfn, compile, compile_raw};
use lazy::{Access, Completion, Demand, DemandStep};
use letfn::{Group, GroupPrototype};
use reduce::{Reduction, Step};

const MAX_FRAMES: usize = 1024;
const INSTRUCTIONS_PER_POLL: u8 = 128;

#[derive(Clone, Copy, Debug)]
enum Slot {
    Local(usize),
    Capture(usize),
    // Only present in a group prototype's capture list, never an Op::Load.
    Peer(usize),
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
    fn variadic_arity(&self) -> Option<usize> {
        std::iter::once(&self.first)
            .chain(&self.overloads)
            .find_map(|method| match method.arity {
                Arity::Fixed(_) => None,
                Arity::Variadic(required) => Some(required),
            })
    }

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
    captures: Captures,
    pub(super) depth: usize,
}

#[derive(Debug)]
enum Captures {
    Lexical(Vec<Value>),
    Group { group: Arc<Group>, member: usize },
}

impl Closure {
    fn capture(&self, index: usize) -> Value {
        match &self.captures {
            Captures::Lexical(values) => values[index].clone(),
            Captures::Group { group, member } => group.capture(*member, index),
        }
    }
}

impl PartialEq for Closure {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
            || matches!(
                (&self.captures, &other.captures),
                (Captures::Group { group: left, member: a }, Captures::Group { group: right, member: b })
                    if a == b && Arc::ptr_eq(left, right)
            )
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
                captures: Captures::Lexical(captures),
                depth,
            }))
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct RecurTarget {
    arity: usize,
    local_base: usize,
    entry: usize,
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
    Unpack(Shape),
    Leave(usize),
    Pop,
    Dup,
    Jump(usize),
    JumpIf {
        test: bool,
        target: usize,
    },
    Vector(usize),
    Set(usize),
    CheckMapKey,
    Map(usize),
    Closure(Prototype),
    LetFn(GroupPrototype),
    Builtin(Builtin, usize),
    StatefulBuiltin(Builtin, usize),
    Call {
        count: usize,
        name: Option<Arc<str>>,
        head: Span,
    },
    Recur(RecurTarget),
    Return,
}

enum Frame {
    Code(CodeFrame),
    Reduce(Box<Reduction>),
    Demand(Box<Demand>),
    Stream(Box<stream::Demand>),
    Sequence(Box<sequence::Demand>),
}

struct CodeFrame {
    closure: Arc<Closure>,
    pc: usize,
    base: usize,
    locals: Vec<Value>,
}

impl CodeFrame {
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
        Ok(Self::for_method(closure, method, locals, base))
    }

    fn for_method(closure: Arc<Closure>, method: Method, locals: Vec<Value>, base: usize) -> Self {
        debug_assert_eq!(locals.len(), method.arity.slots());
        Self {
            closure,
            pc: method.entry,
            base,
            locals,
        }
    }

    fn load(&self, slot: Slot) -> Value {
        match slot {
            Slot::Local(index) => self.locals[index].clone(),
            Slot::Capture(index) => self.closure.capture(index),
            Slot::Peer(_) => unreachable!("peer slot belongs to a letfn prototype"),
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
    let site = CallSite {
        path: eval.path,
        head,
        span,
        name,
    };
    match invoke::<true>(
        target,
        args,
        site,
        (0, 0),
        eval.deadline,
        eval.output,
        eval.engine,
    )? {
        Dispatch::Value(value) => Ok(value),
        Dispatch::Frame(frame) => run(
            eval.engine,
            eval.script.as_ref().map(|script| script.bindings),
            eval.output,
            eval.deadline,
            frame,
        ),
    }
}

pub(super) fn call_main(
    engine: &mut Engine,
    bindings: &ScriptBindings,
    output: &mut dyn Write,
    deadline: Deadline,
    closure: Arc<Closure>,
    args: Vec<Value>,
) -> Result<(), RunError> {
    let path = closure.function.path.clone();
    let frame = CodeFrame::new(closure, args, 0)
        .map_err(|error| RunError::new(Phase::Execution, error).at_file(path.to_string(), None))?;
    run(engine, Some(bindings), output, deadline, Frame::Code(frame))?;
    deadline.check()
}

struct CallSite<'a> {
    path: &'a str,
    head: Span,
    span: Span,
    name: Option<&'a str>,
}

impl CallSite<'_> {
    fn error(&self, span: Span, message: String) -> RunError {
        RunError::new(Phase::Execution, message).at_file(self.path.to_owned(), Some(span))
    }

    fn check_depth(&self, depth: usize) -> Result<(), RunError> {
        if depth >= MAX_FRAMES {
            return Err(self.error(
                self.span,
                format!("Parenox call depth limit ({MAX_FRAMES}) exceeded"),
            ));
        }
        Ok(())
    }
}

enum Dispatch {
    Value(Value),
    Frame(Frame),
}

impl Dispatch {
    fn schedule(self, frames: &mut Vec<Frame>, stack: &mut Vec<Value>) {
        match self {
            Self::Value(value) => stack.push(value),
            Self::Frame(frame) => frames.push(frame),
        }
    }
}

fn invoke<const TIMED: bool>(
    mut target: Value,
    mut args: Vec<Value>,
    site: CallSite<'_>,
    (depth, base): (usize, usize),
    deadline: Deadline,
    output: &mut dyn Write,
    engine: &mut Engine,
) -> Result<Dispatch, RunError> {
    let error = |message| site.error(site.span, message);
    loop {
        return match target {
            Value::Closure(closure) => {
                site.check_depth(depth)?;
                let frame = CodeFrame::new(closure, args, base).map_err(error)?;
                Ok(Dispatch::Frame(Frame::Code(frame)))
            }
            Value::Builtin(Builtin::Apply) => {
                // apply marshals arguments, not a VM frame. Continue with the
                // same dispatcher and frame limit even when the target is apply.
                if matches!(args.last(), Some(Value::LazyMap(_))) {
                    if TIMED {
                        deadline.check()?;
                    }
                    site.check_depth(depth)?;
                    let (id, call) = apply::LazyCall::new(args, &site, &engine.lazy_maps)?;
                    let mut demand =
                        Demand::new(id, Access::Apply(call), &site, base, &engine.lazy_maps);
                    if !demand.ready(&engine.lazy_maps) {
                        return Ok(Dispatch::Frame(Frame::Demand(Box::new(demand))));
                    }
                    let Completion::Apply(frame) =
                        demand.complete::<TIMED>(&mut engine.lazy_maps, deadline)?
                    else {
                        unreachable!("lazy apply completion");
                    };
                    return Ok(Dispatch::Frame(Frame::Code(frame)));
                }
                (target, args) = apply::spread::<TIMED>(args, &site, deadline)?;
                continue;
            }
            Value::Builtin(Builtin::Complement) => {
                if TIMED {
                    deadline.check()?;
                }
                complement::create(args, &site)
                    .map(Dispatch::Value)
                    .map_err(error)
            }
            Value::Builtin(Builtin::Sequence) => match args.len() {
                0 => Err(error("Wrong number of args (0) passed to: sequence".into())),
                1 => {
                    let input = args.pop().expect("sequence input");
                    let value = if matches!(input, Value::List(_)) || input.is_lazy_sequence() {
                        // An existing ISeq (even an empty/lazy one) is returned as-is.
                        input
                    } else {
                        match stream::eager_seq(input, "sequence", true).map_err(error)? {
                            Value::Nil => stream::empty_list(),
                            sequence => sequence,
                        }
                    };
                    Ok(Dispatch::Value(value))
                }
                2 => {
                    if TIMED {
                        deadline.check()?;
                    }
                    site.check_depth(depth)?;
                    let [transducer, input] = args.try_into().expect("checked sequence arity");
                    let input =
                        match stream::eager_seq(input, "sequence source", false).map_err(error)? {
                            Value::List(items) => Some(items),
                            Value::Nil => None,
                            _ => unreachable!("strict sequence input"),
                        };
                    if TIMED {
                        deadline.check()?;
                    }
                    let (slot, producer) = engine
                        .lazy_seqs
                        .transduce(transducer, input)
                        .map_err(error)?;
                    Ok(Dispatch::Frame(Frame::Sequence(Box::new(
                        sequence::Demand::new(slot, producer, sequence::Output::Probe, &site, base),
                    ))))
                }
                _ => Err(error(
                    "Parenox sequence only supports one input collection".into(),
                )),
            },
            Value::Builtin(Builtin::SequenceSink(producer)) => {
                if TIMED {
                    deadline.check()?;
                }
                engine
                    .lazy_seqs
                    .transductions
                    .reduce(producer, args)
                    .map(Dispatch::Value)
                    .map_err(error)
            }
            Value::Builtin(Builtin::Keep) => {
                let [mapper, source] = args.try_into().map_err(|args: Vec<_>| {
                    error(if args.len() == 1 {
                        "Parenox keep transducers are unsupported".into()
                    } else {
                        format!("Wrong number of args ({}) passed to: keep", args.len())
                    })
                })?;
                if TIMED {
                    deadline.check()?;
                }
                engine
                    .lazy_seqs
                    .keep(super::lazy::Keep { mapper, source })
                    .map(Dispatch::Value)
                    .map_err(error)
            }
            Value::Builtin(Builtin::Map) => {
                if TIMED {
                    deadline.check()?;
                }
                if args.len() != 2 {
                    Err(error(
                        "Parenox map requires a mapper and exactly one collection".into(),
                    ))
                } else {
                    let mut args = args.into_iter();
                    let mapper = args.next().expect("checked map arity");
                    let source = args.next().expect("checked map arity");
                    let value = engine.lazy_maps.create(mapper, source).map_err(error)?;
                    Ok(Dispatch::Value(value))
                }
            }
            Value::Builtin(Builtin::LazySeq) => {
                if TIMED {
                    deadline.check()?;
                }
                let [thunk] = args.try_into().expect("lazy-seq lowering passes its thunk");
                engine
                    .lazy_seqs
                    .thunk(thunk)
                    .map(Dispatch::Value)
                    .map_err(error)
            }
            Value::Builtin(Builtin::Cons) => {
                let [head, tail] = args.try_into().map_err(|args: Vec<_>| {
                    error(format!(
                        "Wrong number of args ({}) passed to: cons",
                        args.len()
                    ))
                })?;
                if TIMED {
                    deadline.check()?;
                }
                let result = if tail.is_lazy_sequence() {
                    // Both lazy variants already represent ISeq. Cons retains their
                    // handle without asking for the tail's first element.
                    engine.lazy_seqs.cons(head, tail)
                } else {
                    stream::cons_eager(head, tail)
                };
                result.map(Dispatch::Value).map_err(error)
            }
            Value::Builtin(Builtin::Concat) => {
                if TIMED {
                    deadline.check()?;
                }
                engine
                    .lazy_seqs
                    .concat(Concat::new(args))
                    .map(Dispatch::Value)
                    .map_err(error)
            }
            Value::Builtin(builtin @ (Builtin::Reduce | Builtin::ReduceKv | Builtin::Every)) => {
                site.check_depth(depth)?;
                let reduction = Reduction::new(builtin, args, &site, base).map_err(error)?;
                Ok(Dispatch::Frame(Frame::Reduce(Box::new(reduction))))
            }
            Value::Builtin(builtin) => {
                if builtin.consumes_lazy()
                    && let [Value::LazyMap(id)] = args.as_slice()
                {
                    if TIMED {
                        deadline.check()?;
                    }
                    let mut demand = Demand::new(
                        *id,
                        Access::primitive(builtin),
                        &site,
                        base,
                        &engine.lazy_maps,
                    );
                    if !demand.ready(&engine.lazy_maps) {
                        site.check_depth(depth)?;
                        return Ok(Dispatch::Frame(Frame::Demand(Box::new(demand))));
                    }
                    let Completion::Value(value) =
                        demand.complete::<TIMED>(&mut engine.lazy_maps, deadline)?
                    else {
                        unreachable!("lazy primitive completion");
                    };
                    return Ok(Dispatch::Value(value));
                }
                if builtin.consumes_lazy()
                    && let [Value::LazySeq(id)] = args.as_slice()
                {
                    if TIMED {
                        deadline.check()?;
                    }
                    site.check_depth(depth)?;
                    let demand = stream::Demand::new(*id, Access::primitive(builtin), &site, base);
                    return Ok(Dispatch::Frame(Frame::Stream(Box::new(demand))));
                }
                if TIMED && (writes_output(builtin) || builtin.writes_state()) {
                    deadline.check()?;
                }
                let value = builtin
                    .apply_with_state(&args, output, engine)
                    .map_err(error)?;
                Ok(Dispatch::Value(value))
            }
            _ => Err(site.error(site.head, not_callable(site.name))),
        };
    }
}

fn run(
    engine: &mut Engine,
    bindings: Option<&ScriptBindings>,
    output: &mut dyn Write,
    deadline: Deadline,
    entry: Frame,
) -> Result<Value, RunError> {
    // Specialize once per VM entry, not once per instruction: the untimed
    // loop does not maintain a counter or branch on deadline checks.
    let result = if deadline.budget.is_some() {
        deadline.check()?;
        run_instructions::<true>(engine, bindings, output, deadline, entry).and_then(|value| {
            deadline.check()?;
            Ok(value)
        })
    } else {
        run_instructions::<false>(engine, bindings, output, deadline, entry)
    };
    if result.is_err() {
        // Stateful transducer callbacks cannot be retried after failure. The
        // sink, pending results and source of each interrupted producer are
        // cleaned up without touching previously published chunks.
        engine.lazy_seqs.transductions.abort_active();
    }
    result
}

fn run_instructions<const TIMED: bool>(
    engine: &mut Engine,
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
        let (last, parents) = frames.split_last_mut().expect("active frame");
        let frame = match last {
            Frame::Code(frame) => frame,
            Frame::Reduce(reduction) => {
                match reduction.resume(&mut stack) {
                    Step::Call(args) => {
                        debug_assert_eq!(stack.len(), reduction.base);
                        invoke::<TIMED>(
                            reduction.reducer.clone(),
                            args,
                            reduction.site(),
                            (depth, stack.len()),
                            deadline,
                            output,
                            engine,
                        )?
                        .schedule(&mut frames, &mut stack);
                    }
                    Step::Done(value) => {
                        debug_assert_eq!(stack.len(), reduction.base);
                        frames.pop();
                        if frames.is_empty() {
                            return Ok(value);
                        }
                        stack.push(value);
                    }
                }
                continue;
            }
            Frame::Sequence(demand) => {
                let step = demand.resume::<TIMED>(&mut stack, engine, deadline)?;
                debug_assert_eq!(stack.len(), demand.base);
                match step {
                    sequence::Step::Call { function, args } => invoke::<TIMED>(
                        function,
                        args,
                        demand.site(),
                        (depth, stack.len()),
                        deadline,
                        output,
                        engine,
                    )?
                    .schedule(&mut frames, &mut stack),
                    sequence::Step::Done(value) => {
                        frames.pop();
                        if frames.is_empty() {
                            return Ok(value);
                        }
                        stack.push(value);
                    }
                }
                continue;
            }
            Frame::Stream(demand) => {
                let step = demand.resume::<TIMED>(&mut stack, engine, deadline, depth, |id| {
                    parents.iter().any(
                        |parent| matches!(parent, Frame::Stream(parent) if parent.contains(id)),
                    )
                })?;
                debug_assert_eq!(stack.len(), demand.base);
                match step {
                    stream::Step::Continue => {}
                    stream::Step::Call { function, argument } => invoke::<TIMED>(
                        function,
                        argument.into_iter().collect(),
                        demand.site(),
                        (depth, stack.len()),
                        deadline,
                        output,
                        engine,
                    )?
                    .schedule(&mut frames, &mut stack),
                    stream::Step::ForceMap(id) => invoke::<TIMED>(
                        Value::Builtin(Builtin::Seq),
                        vec![Value::LazyMap(id)],
                        demand.site(),
                        (depth, stack.len()),
                        deadline,
                        output,
                        engine,
                    )?
                    .schedule(&mut frames, &mut stack),
                    stream::Step::ForceSequence { slot, producer } => {
                        let site = demand.site();
                        site.check_depth(depth)?;
                        let next = sequence::Demand::new(
                            slot,
                            producer,
                            sequence::Output::Chunk,
                            &site,
                            stack.len(),
                        );
                        frames.push(Frame::Sequence(Box::new(next)));
                    }
                    stream::Step::Done(value) => {
                        frames.pop();
                        if frames.is_empty() {
                            return Ok(value);
                        }
                        stack.push(value);
                    }
                }
                continue;
            }
            Frame::Demand(demand) => {
                if !demand.entered {
                    demand.entered = true;
                    if parents.iter().any(|frame| {
                        matches!(frame, Frame::Demand(parent) if engine.lazy_maps.same_source(parent.id, demand.id))
                    }) {
                        return Err(demand.error("Parenox recursive lazy map realization is unsupported"));
                    }
                }
                let step = demand.resume::<TIMED>(&mut stack, &mut engine.lazy_maps, deadline)?;
                debug_assert_eq!(stack.len(), demand.base);
                match step {
                    DemandStep::Call { mapper, input } => {
                        invoke::<TIMED>(
                            mapper,
                            vec![input],
                            demand.site(),
                            (depth, stack.len()),
                            deadline,
                            output,
                            engine,
                        )?
                        .schedule(&mut frames, &mut stack);
                    }
                    DemandStep::Complete(Completion::Value(value)) => {
                        frames.pop();
                        if frames.is_empty() {
                            return Ok(value);
                        }
                        stack.push(value);
                    }
                    DemandStep::Complete(Completion::Apply(frame)) => {
                        // Replace the temporary demand, preserving both the
                        // caller's operands and the usual call depth limit.
                        *frames.last_mut().expect("apply demand frame") = Frame::Code(frame);
                    }
                }
                continue;
            }
        };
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
            Op::Unpack(shape) => shape
                .unpack(pop(&mut stack), |value| frame.locals.push(value))
                .map_err(error)?,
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
            Op::Set(count) => {
                let items = take(&mut stack, *count);
                stack.push(Set::literal(items).map_err(error)?);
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
            Op::LetFn(group) => {
                let members = group
                    .instantiate(|slot| frame.load(slot))
                    .ok_or_else(|| error(nesting_limit()))?;
                frame.locals.extend(members);
            }
            Op::Builtin(builtin, count) => {
                if TIMED && writes_output(*builtin) {
                    deadline.check()?;
                }
                let args_start = stack.len() - count;
                let result = builtin.apply(&stack[args_start..], output).map_err(error)?;
                stack.truncate(args_start);
                stack.push(result);
            }
            Op::StatefulBuiltin(builtin, count) => {
                if TIMED && builtin.writes_state() {
                    deadline.check()?;
                }
                let args_start = stack.len() - count;
                if builtin.consumes_lazy()
                    && matches!(&stack[args_start..], [value] if value.is_lazy_sequence())
                {
                    let args = take(&mut stack, *count);
                    let site = CallSite {
                        path: &function.path,
                        head: instruction.span,
                        span: instruction.span,
                        name: None,
                    };
                    invoke::<TIMED>(
                        Value::Builtin(*builtin),
                        args,
                        site,
                        (depth, stack.len()),
                        deadline,
                        output,
                        engine,
                    )?
                    .schedule(&mut frames, &mut stack);
                    continue;
                }
                let result = builtin
                    .apply_with_state(&stack[args_start..], output, engine)
                    .map_err(error)?;
                stack.truncate(args_start);
                stack.push(result);
            }
            Op::Call { count, name, head } => {
                let args = take(&mut stack, *count);
                let target = pop(&mut stack);
                let site = CallSite {
                    path: &function.path,
                    head: *head,
                    span: instruction.span,
                    name: name.as_deref(),
                };
                invoke::<TIMED>(
                    target,
                    args,
                    site,
                    (depth, stack.len()),
                    deadline,
                    output,
                    engine,
                )?
                .schedule(&mut frames, &mut stack);
            }
            Op::Recur(target) => {
                // In a loop expression, earlier operands in this frame may
                // still be live. Only the replacement values belong to recur.
                let start = stack.len() - target.arity;
                debug_assert!(start >= frame.base);
                frame.locals.truncate(target.local_base);
                frame.locals.extend(stack.drain(start..));
                frame.pc = target.entry;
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
