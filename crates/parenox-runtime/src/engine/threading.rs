//! Lower Clojure's thread-first and thread-last forms without evaluating them.

use parenox_frontend::reader::{Form, Kind, MAX_NESTING_DEPTH, Span};

pub(super) struct ExpandError {
    pub(super) span: Span,
    pub(super) message: &'static str,
}

pub(super) fn expand(
    args: &[Form],
    thread_first: bool,
    head_span: Span,
) -> Result<Form, ExpandError> {
    let Some((seed, steps)) = args.split_first() else {
        return Err(ExpandError {
            span: head_span,
            message: "Threading requires an initial expression",
        });
    };
    let mut height = depth(seed, MAX_NESTING_DEPTH).ok_or_else(|| too_deep(seed.span))?;
    let mut threaded = seed.clone();
    for step in steps {
        let step_height = depth(step, MAX_NESTING_DEPTH).ok_or_else(|| too_deep(step.span))?;
        let mut wrappers = 0;
        let mut target = step;
        while let Kind::Metadata(_, inner) = &target.kind {
            wrappers += 1;
            target = inner;
        }
        let sequence = matches!(target.kind, Kind::List(_) | Kind::Quote(_));
        height = if sequence {
            step_height.max(height + wrappers + 1)
        } else {
            step_height.max(height) + 1
        };
        if height > MAX_NESTING_DEPTH {
            return Err(too_deep(step.span));
        }
        threaded = insert(step.clone(), threaded, thread_first, sequence);
    }
    Ok(threaded)
}

fn insert(step: Form, value: Form, thread_first: bool, sequence: bool) -> Form {
    let Form { kind, span } = step;
    let kind = match kind {
        Kind::Metadata(metadata, inner) if sequence => Kind::Metadata(
            metadata,
            Box::new(insert(*inner, value, thread_first, true)),
        ),
        Kind::List(mut items) => {
            if items.is_empty() {
                // (first ()) is nil; leave the generated (nil ...) invalid.
                items.push(Form {
                    kind: Kind::Nil,
                    span,
                });
            }
            add_argument(&mut items, value, thread_first);
            Kind::List(items)
        }
        Kind::Quote(quoted) => {
            // The JVM reader exposes 'x as (quote x) to macros.
            let mut items = vec![
                Form {
                    kind: Kind::Symbol("quote".into()),
                    span,
                },
                *quoted,
            ];
            add_argument(&mut items, value, thread_first);
            Kind::List(items)
        }
        kind => Kind::List(vec![Form { kind, span }, value]),
    };
    Form { kind, span }
}

fn add_argument(items: &mut Vec<Form>, value: Form, thread_first: bool) {
    let index = if thread_first { 1 } else { items.len() };
    items.insert(index, value);
}

fn too_deep(span: Span) -> ExpandError {
    ExpandError {
        span,
        message: "Parenox threaded form nesting limit exceeded",
    }
}

fn depth(form: &Form, budget: usize) -> Option<usize> {
    let remaining = budget.checked_sub(1)?;
    let many = |items: &[Form]| {
        items.iter().try_fold(0, |max, item| {
            depth(item, remaining).map(|height| max.max(height))
        })
    };
    let children = match &form.kind {
        Kind::List(items)
        | Kind::Vector(items)
        | Kind::Map(items)
        | Kind::AutoNamespacedMap { entries: items, .. }
        | Kind::Set(items) => many(items)?,
        Kind::AnonymousFunction(function) => many(&function.body)?,
        Kind::Quote(inner)
        | Kind::SyntaxQuote(inner)
        | Kind::Unquote { form: inner, .. }
        | Kind::Conditional { form: inner, .. } => depth(inner, remaining)?,
        Kind::Metadata(left, right) | Kind::Tagged(left, right) => {
            depth(left, remaining)?.max(depth(right, remaining)?)
        }
        _ => 0,
    };
    Some(children + 1)
}
