//! Prepare a call from already evaluated arguments; invoke dispatches the result.
use std::vec::IntoIter;

use super::{CallSite, Deadline, INSTRUCTIONS_PER_POLL, RunError, Value};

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

pub(super) fn lazy_prefix(
    args: Vec<Value>,
    site: &CallSite<'_>,
) -> Result<(Value, Vec<Value>), RunError> {
    let (target, prefix, tail) = split(args, site)?;
    debug_assert!(matches!(tail, Value::LazyMap(_)));
    let unsupported = match &target {
        Value::Closure(closure) if closure.function.fixed_only() => {
            return Ok((target, prefix.collect()));
        }
        Value::Closure(_) => "Parenox apply with a lazy map does not support variadic functions",
        _ => "Parenox apply with a lazy map requires a fixed-arity closure",
    };
    Err(site.error(site.span, unsupported.into()))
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
