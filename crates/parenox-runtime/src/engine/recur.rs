//! Lexical tail-position checks for loops in the built-in evaluator.
use parenox_frontend::reader::{Form, Kind, Span};

use super::{
    bindings::{BindingForm, ConditionalLet, LetFn},
    core::Builtin,
    macros::SwapVolatile,
    symbol_location,
};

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

#[derive(Clone, Copy)]
struct Scope<'a> {
    is_bound: &'a dyn Fn(&str) -> bool,
    core_excluded: &'a dyn Fn(&str) -> bool,
}

impl Scope<'_> {
    fn core_name(self, operator: &str) -> Option<&str> {
        match symbol_location(operator) {
            (Some("clojure.core"), name) => Some(name),
            (None, name) if !(self.is_bound)(name) && !(self.core_excluded)(name) => Some(name),
            _ => None,
        }
    }
}

pub(super) fn validate_loop(
    pairs: &[[Form; 2]],
    body: &[Form],
    is_bound: impl Fn(&str) -> bool,
    core_excluded: impl Fn(&str) -> bool,
) -> Checked {
    let scope = Scope {
        is_bound: &is_bound,
        core_excluded: &core_excluded,
    };
    bindings(pairs, body, Some(pairs.len()), scope, BindingForm::Loop)
}

fn bindings(
    pairs: &[[Form; 2]],
    body_forms: &[Form],
    tail: Option<usize>,
    scope: Scope<'_>,
    kind: BindingForm,
) -> Checked {
    let mut locals = Vec::new();
    for [name, init] in pairs {
        let pattern = kind.pattern(name)?;
        form(
            init,
            None,
            Scope {
                is_bound: &|operator| locals.contains(&operator) || (scope.is_bound)(operator),
                ..scope
            },
        )?;
        locals.extend(pattern.names());
    }
    body(
        body_forms,
        tail,
        Scope {
            is_bound: &|operator| locals.contains(&operator) || (scope.is_bound)(operator),
            ..scope
        },
    )
}

fn body(forms: &[Form], tail: Option<usize>, scope: Scope<'_>) -> Checked {
    if let Some((last, prefix)) = forms.split_last() {
        for expr in prefix {
            form(expr, None, scope)?;
        }
        form(last, tail, scope)?;
    }
    Ok(())
}

fn form(expr: &Form, tail: Option<usize>, scope: Scope<'_>) -> Checked {
    match &expr.kind {
        Kind::List(items) => {
            let Some((head, args)) = items.split_first() else {
                return Ok(());
            };
            let Kind::Symbol(operator) = &head.kind else {
                form(head, None, scope)?;
                return body(args, None, scope);
            };
            match operator.as_str() {
                "quote" | "fn*" => return Ok(()),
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
            let binding = match (operator.as_str(), core) {
                ("let*", _) => Some(BindingForm::RawLet),
                ("loop*", _) | (_, Some("loop")) => Some(BindingForm::Loop),
                (_, Some("let")) => Some(BindingForm::Let),
                _ => None,
            };
            if let Some(kind) = binding
                && let Some((vector, forms)) = args.split_first()
                && let Kind::Vector(items) = &vector.kind
            {
                let (pairs, _) = items.as_chunks::<2>();
                let tail = if kind == BindingForm::Loop {
                    Some(pairs.len())
                } else {
                    tail
                };
                return bindings(pairs, forms, tail, scope, kind);
            }
            match core {
                Some("fn" | "lazy-seq") => return Ok(()),
                Some("vswap!") => {
                    SwapVolatile::parse(args, head.span)?;
                    return body(args, None, scope);
                }
                Some("and" | "or") => return body(args, tail, scope),
                Some(name @ ("if-let" | "when-let")) => {
                    let branch = ConditionalLet::parse(name, args, expr.span)?;
                    form(branch.init, None, scope)?;
                    body(
                        branch.then,
                        tail,
                        Scope {
                            is_bound: &|name| {
                                branch.pattern.names().any(|local| local == name)
                                    || (scope.is_bound)(name)
                            },
                            ..scope
                        },
                    )?;
                    return body(branch.otherwise, tail, scope);
                }
                Some("letfn") => {
                    let bindings = LetFn::parse(args, expr.span)?;
                    return body(
                        bindings.body,
                        tail,
                        Scope {
                            is_bound: &|name| {
                                bindings.members.iter().any(|member| member.name == name)
                                    || (scope.is_bound)(name)
                            },
                            ..scope
                        },
                    );
                }
                Some("when" | "when-not") => {
                    if let Some((test, forms)) = args.split_first() {
                        form(test, None, scope)?;
                        return body(forms, tail, scope);
                    }
                    return Ok(());
                }
                // A resolved var or local is a regular call, not a macro.
                None if (scope.is_bound)(operator) => return body(args, None, scope),
                _ => {}
            }
            // Do not guess whether unsupported macros evaluate their
            // arguments or establish a recursion point of their own.
            if core.and_then(Builtin::named).is_some() {
                body(args, None, scope)?;
            }
        }
        Kind::Vector(items) | Kind::Map(items) | Kind::Set(items) => {
            for item in items {
                form(item, None, scope)?;
            }
        }
        _ => {}
    }
    Ok(())
}
