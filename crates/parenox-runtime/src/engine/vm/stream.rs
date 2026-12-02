//! Demand for lazy sequences of unknown length. Thunk returns and concat
//! operands normalize in the same continuation, never on the Rust call stack.
use std::{mem, sync::Arc};

use super::{CallSite, Deadline, Engine, RunError, Span, Value, lazy::Access, pop};
use crate::engine::{
    collection_ops,
    concat::Concat,
    lazy::{LazyMapId, LazySeqId, LazySeqState},
};

// A productive cycle need not allocate any new cells while it is traversed.
// Bound materialized output separately from the sequence arena itself.
const BUTLAST_LIMIT: usize = 256 * 1024;

pub(super) enum Step {
    Continue,
    Call(Value),
    ForceMap(LazyMapId),
    Done(Value),
}

enum Cursor {
    Source(Value),
    Ready(Value),
    AwaitThunk(LazySeqId),
    AwaitMap,
}

enum Pending {
    Thunk(LazySeqId),
    Concat(LazySeqId, Concat),
}

impl Pending {
    fn id(&self) -> LazySeqId {
        match self {
            Self::Thunk(id) | Self::Concat(id, _) => *id,
        }
    }
}

pub(super) struct Demand {
    pub(super) base: usize,
    path: Arc<str>,
    span: Span,
    access: Access,
    counted: usize,
    cursor: Option<Cursor>,
    pending: Vec<Pending>,
}

impl Demand {
    pub(super) fn new(id: LazySeqId, access: Access, site: &CallSite<'_>, base: usize) -> Self {
        Self {
            base,
            path: site.path.into(),
            span: site.span,
            access,
            counted: 0,
            cursor: Some(Cursor::Source(Value::LazySeq(id))),
            pending: Vec::new(),
        }
    }

    pub(super) fn site(&self) -> CallSite<'_> {
        CallSite {
            path: &self.path,
            head: self.span,
            span: self.span,
            name: Some("lazy sequence"),
        }
    }

    pub(super) fn contains(&self, id: LazySeqId) -> bool {
        matches!(self.cursor, Some(Cursor::AwaitThunk(active)) if active == id)
            || self.pending.iter().any(|entry| entry.id() == id)
    }

    pub(super) fn resume<const TIMED: bool>(
        &mut self,
        stack: &mut Vec<Value>,
        engine: &mut Engine,
        deadline: Deadline,
        depth: usize,
        active_parent: impl Fn(LazySeqId) -> bool,
    ) -> Result<Step, RunError> {
        let path = &self.path;
        let span = self.span;
        let error = |message| {
            CallSite {
                path,
                head: span,
                span,
                name: None,
            }
            .error(span, message)
        };
        let cursor = match self.cursor.take().expect("active lazy sequence demand") {
            Cursor::AwaitThunk(id) => {
                let result = pop(stack);
                if TIMED {
                    deadline.check()?;
                }
                engine
                    .lazy_seqs
                    .set(id, LazySeqState::Returned(result.clone()));
                self.pending.push(Pending::Thunk(id));
                Cursor::Source(result)
            }
            Cursor::AwaitMap => Cursor::Ready(pop(stack)),
            Cursor::Source(source) => match source {
                Value::LazyMap(id) => {
                    self.cursor = Some(Cursor::AwaitMap);
                    return Ok(Step::ForceMap(id));
                }
                Value::LazySeq(id) => match engine.lazy_seqs.state(id) {
                    LazySeqState::Ready(value) => Cursor::Ready(value.clone()),
                    LazySeqState::Cell { .. } => Cursor::Ready(Value::LazySeq(id)),
                    state => {
                        if self.contains(id) || active_parent(id) {
                            return Err(error(
                                "Parenox recursive lazy sequence realization is unsupported".into(),
                            ));
                        }
                        self.site().check_depth(depth + self.pending.len())?;
                        match state {
                            LazySeqState::Thunk(thunk) => {
                                if TIMED {
                                    deadline.check()?;
                                }
                                self.cursor = Some(Cursor::AwaitThunk(id));
                                return Ok(Step::Call(thunk.clone()));
                            }
                            LazySeqState::Returned(value) => {
                                self.pending.push(Pending::Thunk(id));
                                Cursor::Source(value.clone())
                            }
                            LazySeqState::Concat(concat) => {
                                if let Some(first) = concat.current() {
                                    self.pending.push(Pending::Concat(id, concat.clone()));
                                    Cursor::Source(first.clone())
                                } else {
                                    if TIMED {
                                        deadline.check()?;
                                    }
                                    engine.lazy_seqs.set(id, LazySeqState::Ready(Value::Nil));
                                    Cursor::Ready(Value::Nil)
                                }
                            }
                            _ => unreachable!("ready sequences handled above"),
                        }
                    }
                },
                eager => Cursor::Ready(eager_seq(eager, "lazy sequence").map_err(error)?),
            },
            Cursor::Ready(ready) => {
                let empty = matches!(ready, Value::Nil);
                if let Some(entry) = self.pending.pop() {
                    if TIMED {
                        deadline.check()?;
                    }
                    match entry {
                        Pending::Thunk(id) => {
                            engine.lazy_seqs.set(id, LazySeqState::Ready(ready.clone()));
                            Cursor::Ready(ready)
                        }
                        Pending::Concat(id, concat) if concat.advance().is_none() => {
                            engine.lazy_seqs.set(id, LazySeqState::Ready(ready.clone()));
                            Cursor::Ready(ready)
                        }
                        Pending::Concat(id, concat) if empty => {
                            if let Some(other) = concat.advance() {
                                let source = other.current().expect("next concat operand").clone();
                                self.pending.push(Pending::Concat(id, other));
                                Cursor::Source(source)
                            } else {
                                engine.lazy_seqs.set(id, LazySeqState::Ready(Value::Nil));
                                Cursor::Ready(Value::Nil)
                            }
                        }
                        Pending::Concat(id, concat) => {
                            let (head, rest) = split(&ready, engine);
                            let tail = match concat.tail(rest) {
                                Some(tail) => engine.lazy_seqs.concat(tail).map_err(error)?,
                                None => Value::Nil,
                            };
                            engine.lazy_seqs.set(id, LazySeqState::Cell { head, tail });
                            Cursor::Ready(Value::LazySeq(id))
                        }
                    }
                } else {
                    return self.access(ready, engine);
                }
            }
        };
        self.cursor = Some(cursor);
        Ok(Step::Continue)
    }

    fn access(&mut self, ready: Value, engine: &Engine) -> Result<Step, RunError> {
        let path = &self.path;
        let span = self.span;
        let error = |message| {
            RunError::new(super::Phase::Execution, message).at_file(path.to_string(), Some(span))
        };
        if matches!(ready, Value::Nil) {
            return Ok(Step::Done(match &mut self.access {
                Access::Rest => empty_list(),
                Access::Count => Value::Integer(self.counted as i64),
                Access::Empty => Value::Bool(true),
                Access::Last(last) => mem::replace(last, Value::Nil),
                Access::ButLast { prefix, .. } => {
                    collection_ops::butlast_items(mem::take(prefix)).map_err(error)?
                }
                _ => Value::Nil,
            }));
        }
        Ok(match &mut self.access {
            Access::Seq(0) => Step::Done(ready),
            Access::Item(0) => Step::Done(split(&ready, engine).0),
            Access::Rest => {
                let (_, tail) = split(&ready, engine);
                Step::Done(if matches!(tail, Value::Nil) {
                    empty_list()
                } else {
                    tail
                })
            }
            Access::Empty => Step::Done(Value::Bool(false)),
            Access::Count => {
                if let Value::List(items) = &ready {
                    return Ok(Step::Done(Value::Integer(
                        (self.counted + items.items().len()) as i64,
                    )));
                }
                self.counted += 1;
                self.cursor = Some(Cursor::Source(split(&ready, engine).1));
                Step::Continue
            }
            Access::Last(last) => {
                if let Value::List(items) = &ready {
                    return Ok(Step::Done(
                        items.items().last().expect("nonempty ready list").clone(),
                    ));
                }
                let (head, tail) = split(&ready, engine);
                *last = head;
                self.cursor = Some(Cursor::Source(tail));
                Step::Continue
            }
            Access::ButLast { prefix, last } => {
                let (head, tail) = split(&ready, engine);
                if let Some(previous) = last.replace(head) {
                    if prefix.len() == BUTLAST_LIMIT {
                        return Err(error(format!(
                            "Parenox butlast item limit ({BUTLAST_LIMIT}) exceeded"
                        )));
                    }
                    prefix
                        .try_reserve(1)
                        .map_err(|cause| error(format!("Cannot stage butlast result: {cause}")))?;
                    prefix.push(previous);
                }
                self.cursor = Some(Cursor::Source(tail));
                Step::Continue
            }
            Access::Seq(skip) | Access::Item(skip) => {
                *skip -= 1;
                self.cursor = Some(Cursor::Source(split(&ready, engine).1));
                Step::Continue
            }
            Access::Apply(_) => unreachable!("unknown lazy apply is unsupported"),
        })
    }
}

fn eager_seq(value: Value, context: &str) -> Result<Value, String> {
    Ok(match value {
        Value::Nil => Value::Nil,
        Value::List(items) | Value::Vector(items) | Value::MapEntry(items) => {
            items.nonempty_suffix(0).map_or(Value::Nil, Value::List)
        }
        Value::Queue(queue) => queue.seq(0).unwrap_or(Value::Nil),
        Value::Map(map) => return collection_ops::map_seq(&map, 0),
        _ => {
            return Err(format!(
                "Parenox {context} supports nil, lists, vectors, map entries, maps, queues and lazy sequences"
            ));
        }
    })
}

pub(super) fn cons_eager(head: Value, tail: Value) -> Result<Value, String> {
    let tail = eager_seq(tail, "cons tail")?;
    collection_ops::conj(&tail, &[head])
}

fn split(ready: &Value, engine: &Engine) -> (Value, Value) {
    match ready {
        Value::List(items) => (
            items.items()[0].clone(),
            items.nonempty_suffix(1).map_or(Value::Nil, Value::List),
        ),
        Value::LazyMap(id) => {
            let next = id.advance(1);
            let tail = if next.offset() < engine.lazy_maps.len(*id) {
                Value::LazyMap(next)
            } else {
                Value::Nil
            };
            (
                engine
                    .lazy_maps
                    .value(*id)
                    .expect("forced map head")
                    .clone(),
                tail,
            )
        }
        Value::LazySeq(id) => {
            let LazySeqState::Cell { head, tail } = engine.lazy_seqs.state(*id) else {
                unreachable!("forced lazy sequence cell");
            };
            (head.clone(), tail.clone())
        }
        _ => unreachable!("nonempty normalized lazy sequence"),
    }
}

pub(super) fn empty_list() -> Value {
    Value::list(Vec::new()).expect("empty list fits")
}
