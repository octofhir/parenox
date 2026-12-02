//! Prepare a call from already evaluated arguments; invoke dispatches the result.
use super::{CallSite, Deadline, INSTRUCTIONS_PER_POLL, RunError, Value};

pub(super) fn spread<const TIMED: bool>(
    args: Vec<Value>,
    site: &CallSite<'_>,
    deadline: Deadline,
) -> Result<(Value, Vec<Value>), RunError> {
    if TIMED {
        deadline.check()?;
    }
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
    let tail = match &tail {
        Value::Nil => &[],
        Value::List(items) | Value::Vector(items) | Value::MapEntry(items) => items.items(),
        _ => {
            return Err(error(
                "Parenox apply supports nil, lists, vectors and map entries as its final argument"
                    .into(),
            ));
        }
    };
    let mut args: Vec<_> = args.collect();
    args.try_reserve(tail.len())
        .map_err(|cause| error(format!("Cannot stage apply arguments: {cause}")))?;
    if TIMED {
        for chunk in tail.chunks(usize::from(INSTRUCTIONS_PER_POLL)) {
            deadline.check()?;
            args.extend_from_slice(chunk);
        }
        deadline.check()?;
    } else {
        args.extend_from_slice(tail);
    }
    Ok((target, args))
}
