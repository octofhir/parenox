//! Prepare a call from already evaluated arguments; invoke dispatches the result.
use std::{sync::Arc, vec::IntoIter};

use super::{
    Arity, CallSite, Closure, CodeFrame, Deadline, INSTRUCTIONS_PER_POLL, Method, RunError, Value,
};
use crate::engine::lazy::{LazyMapId, LazyMaps};

fn split(
    args: Vec<Value>,
    site: &CallSite<'_>,
) -> Result<(Value, IntoIter<Value>, Value), RunError> {
    let error = |message| site.error(site.span, message);
    if args.len() < 2 {
        return Err(error(format!(
            "Wrong number of args ({}) passed to: apply",
            args.len()
        )));
    }
    let mut args = args.into_iter();
    let target = args.next().expect("checked apply arity");
    if !matches!(&target, Value::Closure(_) | Value::Builtin(_)) {
        return Err(error("Parenox apply requires a supported function".into()));
    }
    let tail = args.next_back().expect("checked apply arity");
    Ok((target, args, tail))
}

pub(super) fn spread<const TIMED: bool>(
    args: Vec<Value>,
    site: &CallSite<'_>,
    deadline: Deadline,
) -> Result<(Value, Vec<Value>), RunError> {
    if TIMED {
        deadline.check()?;
    }
    let (target, args, tail) = split(args, site)?;
    let tail = match &tail {
        Value::Nil => &[],
        Value::LazySeq(_) => {
            return Err(site.error(
                site.span,
                "Parenox apply with an unknown-length lazy sequence is unsupported".into(),
            ));
        }
        Value::List(items) | Value::Vector(items) | Value::MapEntry(items) => items.items(),
        _ => {
            return Err(site.error(
                site.span,
                "Parenox apply supports nil, lists, vectors and map entries as its final argument"
                    .into(),
            ));
        }
    };
    Ok((
        target,
        append::<TIMED>(args.collect(), tail, site, deadline)?,
    ))
}

pub(super) struct LazyCall {
    closure: Arc<Closure>,
    prefix: Vec<Value>,
    // The full tail is needed for fixed-only closures and short calls.
    variadic: Option<Method>,
    pub(super) forced_tail: usize,
}

impl LazyCall {
    pub(super) fn new(
        args: Vec<Value>,
        site: &CallSite<'_>,
        maps: &LazyMaps,
    ) -> Result<(LazyMapId, Self), RunError> {
        let (target, prefix, tail) = split(args, site)?;
        let Value::Closure(closure) = target else {
            return Err(site.error(
                site.span,
                "Parenox apply with a lazy map requires a compiled function".into(),
            ));
        };
        let Value::LazyMap(id) = tail else {
            unreachable!("lazy apply tail");
        };
        let tail_len = maps.len(id) - id.offset();
        let prefix: Vec<_> = prefix.collect();
        let forced_tail = if let Some(required) = closure.function.variadic_arity() {
            // RestFn.applyTo counts at most required+1 arguments, but calls
            // next once more. apply's seq/spread also touches the first
            // mapped value when there are no explicit args, or four or more.
            let initial = usize::from(prefix.is_empty() || prefix.len() >= 4);
            initial
                .max((required + 2).saturating_sub(prefix.len()))
                .min(tail_len)
        } else {
            tail_len
        };
        let total = prefix.len() + tail_len;
        let variadic = closure
            .function
            .select(total)
            .filter(|method| matches!(method.arity, Arity::Variadic(required) if total > required));
        Ok((
            id,
            Self {
                closure,
                prefix,
                variadic,
                forced_tail,
            },
        ))
    }

    pub(super) fn prepare<const TIMED: bool>(
        self,
        id: LazyMapId,
        base: usize,
        maps: &mut LazyMaps,
        site: &CallSite<'_>,
        deadline: Deadline,
    ) -> Result<CodeFrame, RunError> {
        let Self {
            closure,
            mut prefix,
            variadic,
            ..
        } = self;
        let error = |message| site.error(site.span, message);
        if let Some(method) = variadic {
            let Arity::Variadic(required) = method.arity else {
                unreachable!("lazy variadic plan");
            };
            let explicit_rest = if prefix.len() > required {
                prefix.split_off(required)
            } else {
                Vec::new()
            };
            let consumed = required - prefix.len();
            for index in 0..consumed {
                prefix.push(
                    maps.value(id.advance(index))
                        .expect("required lazy arguments were forced")
                        .clone(),
                );
            }
            if TIMED {
                deadline.check()?;
            }
            let rest = maps
                .prepend(explicit_rest, id.advance(consumed))
                .map_err(error)?;
            prefix.push(rest);
            return Ok(CodeFrame::for_method(closure, method, prefix, base));
        }

        for segment in maps.realized_tail(id) {
            if !segment.is_empty() {
                prefix = append::<TIMED>(prefix, segment, site, deadline)?;
            }
        }
        CodeFrame::new(closure, prefix, base).map_err(error)
    }
}

pub(super) fn append<const TIMED: bool>(
    mut args: Vec<Value>,
    tail: &[Value],
    site: &CallSite<'_>,
    deadline: Deadline,
) -> Result<Vec<Value>, RunError> {
    args.try_reserve(tail.len())
        .map_err(|cause| site.error(site.span, format!("Cannot stage apply arguments: {cause}")))?;
    if TIMED {
        for chunk in tail.chunks(usize::from(INSTRUCTIONS_PER_POLL)) {
            deadline.check()?;
            args.extend_from_slice(chunk);
        }
        deadline.check()?;
    } else {
        args.extend_from_slice(tail);
    }
    Ok(args)
}
