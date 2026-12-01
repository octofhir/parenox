//! Lexical tail-position checks for loops in the built-in evaluator.
use parenox_frontend::reader::{Form, Kind, Span};

use super::core::Builtin;

type Checked = Result<(), (Span, String)>;

pub(super) fn check_arity(expected: Option<usize>, actual: usize) -> Result<(), String> {
    match expected {
        None => Err("Can only recur from tail position".into()),
        Some(expected) if expected != actual => Err(format!(
            "Mismatched argument count to recur, expected: {expected} args, got: {actual}"
        )),
        Some(_) => Ok(()),
    }
}

const TRACKED: [&str; 6] = ["loop", "let", "and", "or", "when", "when-not"];

#[derive(Clone, Copy)]
struct Scope(u8);

impl Scope {
    fn new(is_core: impl Fn(&'static str) -> bool) -> Self {
        let mut scope = 0;
        for (index, name) in TRACKED.into_iter().enumerate() {
            if is_core(name) {
                scope |= 1 << index;
            }
        }
        Self(scope)
    }

    fn bind(&mut self, form: &Form) {
        if let Some(index) = form.symbol().and_then(tracked_index) {
            self.0 &= !(1 << index);
        }
    }

    fn core_name(self, operator: &str) -> Option<&str> {
        if let Some((namespace, name)) = operator.split_once('/') {
            return (namespace == "clojure.core").then_some(name);
        }
        tracked_index(operator)
            .is_none_or(|index| (self.0 & (1 << index)) != 0)
            .then_some(operator)
    }
}

fn tracked_index(operator: &str) -> Option<usize> {
    TRACKED.into_iter().position(|name| name == operator)
}

pub(super) fn validate_loop(
    pairs: &[[Form; 2]],
    body: &[Form],
    is_core: impl Fn(&'static str) -> bool,
) -> Checked {
    bindings(pairs, body, Some(pairs.len()), Scope::new(is_core))
}

fn bindings(
    pairs: &[[Form; 2]],
    body_forms: &[Form],
    tail: Option<usize>,
    mut scope: Scope,
) -> Checked {
    for [name, init] in pairs {
        form(init, None, scope)?;
        scope.bind(name);
    }
    body(body_forms, tail, scope)
}

fn body(forms: &[Form], tail: Option<usize>, scope: Scope) -> Checked {
    if let Some((last, prefix)) = forms.split_last() {
        for expr in prefix {
            form(expr, None, scope)?;
        }
        form(last, tail, scope)?;
    }
    Ok(())
}

fn form(expr: &Form, tail: Option<usize>, scope: Scope) -> Checked {
    match &expr.kind {
        Kind::List(items) => {
            let Some((head, args)) = items.split_first() else {
                return Ok(());
            };
            let Kind::Symbol(operator) = &head.kind else {
                return Ok(());
            };
            match operator.as_str() {
                "quote" => return Ok(()),
                "recur" => {
                    check_arity(tail, args.len()).map_err(|error| (head.span, error))?;
                    return body(args, None, scope);
                }
                "do" => return body(args, tail, scope),
                "if" => {
                    if let Some((test, branches)) = args.split_first() {
                        form(test, None, scope)?;
                        for branch in branches {
                            form(branch, tail, scope)?;
                        }
                    }
                    return Ok(());
                }
                _ => {}
            }
            let core = scope.core_name(operator);
            let looping = operator == "loop*" || core == Some("loop");
            if (looping || operator == "let*" || core == Some("let"))
                && let Some((vector, forms)) = args.split_first()
                && let Kind::Vector(items) = &vector.kind
            {
                let (pairs, _) = items.as_chunks::<2>();
                let tail = if looping { Some(pairs.len()) } else { tail };
                return bindings(pairs, forms, tail, scope);
            }
            match core {
                Some("and" | "or") => return body(args, tail, scope),
                Some("when" | "when-not") => {
                    if let Some((test, forms)) = args.split_first() {
                        form(test, None, scope)?;
                        return body(forms, tail, scope);
                    }
                    return Ok(());
                }
                // A shadowed core name is a regular call, not a macro.
                None if tracked_index(operator).is_some() => return body(args, None, scope),
                _ => {}
            }
            // Do not guess whether unsupported macros evaluate their
            // arguments or establish a recursion point of their own.
            if core.and_then(Builtin::named).is_some() {
                body(args, None, scope)?;
            }
        }
        Kind::Vector(items) | Kind::Map(items) => {
            for item in items {
                form(item, None, scope)?;
            }
        }
        _ => {}
    }
    Ok(())
}
