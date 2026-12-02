//! Lower source reader literals before evaluating or compiling a form.
use std::mem;
use std::sync::atomic::{AtomicU64, Ordering};

use parenox_frontend::reader::{Form, Kind, Span};

// Whitespace makes these local names unspellable as source symbol tokens.
const INTERNAL_PREFIX: &str = "\tparenox-anon:";
const MAX_QUOTED_PARAMETERS: usize = 256;
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(super) fn printed_symbol(name: &str) -> &str {
    name.strip_prefix(INTERNAL_PREFIX).unwrap_or(name)
}

pub(super) fn rewrite(form: &mut Form) -> Result<(), (Span, String)> {
    visit(form, None)
}

fn visit(form: &mut Form, scope: Option<u64>) -> Result<(), (Span, String)> {
    let span = form.span;
    match &mut form.kind {
        Kind::AnonymousFunction(f) => {
            if scope.is_some() {
                return Err((span, "Nested #() forms are not allowed".into()));
            }
            // Quoted #() expands to data and may exceed the compiler's
            // 20-parameter limit. Bound this before allocating the vector.
            if f.required > MAX_QUOTED_PARAMETERS {
                return Err((
                    span,
                    format!("Parenox #() supports at most {MAX_QUOTED_PARAMETERS} parameter slots"),
                ));
            }
            let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            let mut params: Vec<_> = (1..=f.required)
                .map(|index| symbol(format!("{INTERNAL_PREFIX}p{index}__{id}#"), span))
                .collect();
            if f.variadic {
                params.push(symbol("&".into(), span));
                params.push(symbol(rest_name(id), span));
            }
            for child in &mut f.body {
                visit(child, Some(id))?;
            }
            form.kind = Kind::List(vec![
                symbol("fn*".into(), span),
                Form {
                    kind: Kind::Vector(params),
                    span,
                },
                Form {
                    kind: Kind::List(mem::take(&mut f.body)),
                    span,
                },
            ]);
        }
        Kind::AnonymousArgument(argument) => {
            let Some(id) = scope else {
                return Err((span, "Anonymous argument outside #()".into()));
            };
            let name = match argument.as_str() {
                "%&" => rest_name(id),
                name => format!("{INTERNAL_PREFIX}p{}__{id}#", &name[1..]),
            };
            form.kind = Kind::Symbol(name);
        }
        Kind::List(items)
        | Kind::Vector(items)
        | Kind::Set(items)
        | Kind::Map(items)
        | Kind::AutoNamespacedMap { entries: items, .. } => {
            for child in items {
                visit(child, scope)?;
            }
        }
        Kind::Quote(child)
        | Kind::SyntaxQuote(child)
        | Kind::Unquote { form: child, .. }
        | Kind::Conditional { form: child, .. } => visit(child, scope)?,
        Kind::Metadata(meta, child) | Kind::Tagged(meta, child) => {
            visit(meta, scope)?;
            visit(child, scope)?;
        }
        _ => {}
    }
    Ok(())
}

fn symbol(name: String, span: Span) -> Form {
    Form {
        kind: Kind::Symbol(name),
        span,
    }
}

fn rest_name(id: u64) -> String {
    format!("{INTERNAL_PREFIX}rest__{id}#")
}
