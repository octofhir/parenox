//! Literal dispatch and narrowing for the Clojure case macro.
use std::collections::BTreeSet;
use std::slice;

use super::flow::{has_closed_scalar_class, narrow_by_type, narrow_literal, refine_owner};
use super::{Checker, Env, Value};
use crate::reader::{Form, Kind, Span};
use crate::types::{IntegerClass, Type};

impl Checker<'_> {
    pub(super) fn case_form(
        &mut self,
        forms: &[Form],
        span: Span,
        env: &Env,
        tail: bool,
        stock: bool,
    ) -> Value {
        let Some((input, clauses)) = forms.split_first() else {
            self.error("PNX2554", span, "case requires an expression");
            return Value::new(Type::Unknown);
        };
        let subject = self.infer(input, env);
        let (pairs, fallback) = clauses.as_chunks::<2>();
        let mut tests = BTreeSet::new();
        let mut branches = Vec::with_capacity(pairs.len());
        for [constants, result] in pairs {
            let mut quote = None;
            let constants = match &constants.without_metadata().kind {
                Kind::List(forms) => forms.as_slice(),
                Kind::Quote(quoted) => {
                    // The reader expands 'x to (quote x), a case test group.
                    quote = Some(Form {
                        kind: Kind::Symbol("quote".into()),
                        span: constants.span,
                    });
                    slice::from_ref(quoted.as_ref())
                }
                _ => slice::from_ref(constants),
            };
            let mut keys = Vec::with_capacity(constants.len() + usize::from(quote.is_some()));
            for constant in quote.iter().chain(constants) {
                let Some(key) = self.case_constant(constant, env) else {
                    return self.unsupported(constant.span,
                        "case analysis supports nil, booleans, characters, strings, keywords, symbols and integers in the signed long range");
                };
                if !tests.insert(key.clone()) {
                    self.error(
                        "PNX2790",
                        constant.span,
                        format!("Duplicate case test constant {key}"),
                    );
                    return Value::new(Type::Unknown);
                }
                keys.push(key);
            }
            // An empty group contributes no branch to the macro expansion.
            if !keys.is_empty() {
                branches.push((keys, result));
            }
        }
        if !pairs.is_empty() && branches.is_empty() {
            self.error(
                "PNX1001",
                span,
                "case requires a test constant when clauses are supplied",
            );
            return Value::new(Type::Unknown);
        }

        let local = input.symbol();
        let selector = self.selector(input, env);
        let mut remaining = if subject.stops_evaluation() {
            Type::Never
        } else {
            subject.known
        };
        // JVM dispatch can call hashCode, equiv or Number.intValue. When
        // there is no default it can also print the unmatched subject.
        if self.throws.is_some()
            && (!tests.is_empty() || fallback.is_empty())
            && !has_closed_scalar_class(&remaining)
        {
            self.may_throw();
        }
        let mut outcomes = Vec::new();
        let mut matched = false;
        // The JVM uses Number.intValue only when every label fits an int.
        let integer_dispatch = tests.iter().all(|test| {
            test.exact_long_value()
                .is_some_and(|value| i32::try_from(value).is_ok())
        });
        let keyword_identity =
            stock && !self.globals.has_core_root_writes() && distinct_keyword_hashes(&tests);
        for (keys, result) in branches {
            let select = |ty: &Type| {
                Type::union(keys.iter().map(|key| {
                    if keyword_identity {
                        narrow_keyword_identity(ty, key)
                    } else {
                        narrow_case_match(ty, key, integer_dispatch)
                    }
                }))
            };
            let selected = select(&remaining);
            for key in &keys {
                remaining = narrow_literal(&remaining, key, false);
            }
            matched |= selected != Type::Never;
            let mut branch_env = env.clone();
            if selected != Type::Never
                && let Some(selector) = &selector
            {
                refine_owner(selector, &mut branch_env, select);
            }
            let branch = self.case_branch(result, local, selected, branch_env, tail);
            outcomes.push(branch);
        }
        if let Some(fallback) = fallback.first() {
            let mut branch_env = env.clone();
            if remaining != Type::Never
                && let Some(selector) = &selector
            {
                refine_owner(selector, &mut branch_env, |ty| {
                    let mut rest = ty.clone();
                    for key in &tests {
                        rest = narrow_literal(&rest, key, false);
                    }
                    rest
                });
            }
            let branch = self.case_branch(fallback, local, remaining, branch_env, tail);
            outcomes.push(branch);
        } else if remaining != Type::Never {
            self.illegal_argument();
            if (!matched && remaining != Type::Unknown)
                || (selector
                    .as_ref()
                    .is_some_and(|selector| !selector.keys.is_empty())
                    && finite_tag(&remaining))
            {
                self.error(
                    "PNX2802",
                    input.span,
                    format!("case has no matching clause for {remaining}"),
                );
            }
        }
        Value::union_branches(outcomes)
    }

    fn case_constant(&mut self, form: &Form, env: &Env) -> Option<Type> {
        match form.without_metadata().kind {
            Kind::Nil | Kind::Bool(_) | Kind::Character(_) | Kind::String(_) | Kind::Keyword(_) => {
                Some(self.infer(form, env).known)
            }
            Kind::Symbol(ref symbol) => Some(Type::Sym(symbol.clone())),
            // Dispatch compares the integer value. Refinement intersects the
            // label with the subject so its JVM numeric class is retained.
            Kind::Number => self
                .infer(form, env)
                .known
                .exact_long_value()
                .map(|value| Type::exact_long(value, IntegerClass::Any)),
            _ => None,
        }
    }

    fn case_branch(
        &mut self,
        form: &Form,
        local: Option<&str>,
        ty: Type,
        mut env: Env,
        tail: bool,
    ) -> Value {
        let reachable = ty != Type::Never;
        if let Some(value) = local.and_then(|name| env.get_mut(name)) {
            value.narrow(ty);
        }
        self.infer_path(form, &env, reachable, tail)
    }
}

fn narrow_case_match(actual: &Type, key: &Type, integer_dispatch: bool) -> Type {
    if !integer_dispatch {
        return narrow_literal(actual, key, true);
    }
    match actual {
        Type::Union(parts) => {
            Type::union(parts.iter().map(|part| narrow_case_match(part, key, true)))
        }
        // A custom Number can compare equal to a label and fail integer?.
        Type::Any | Type::Unknown | Type::SpecValue | Type::SpecTruthy => {
            narrow_by_type(actual, &Type::Number, true)
        }
        _ => narrow_literal(actual, key, true),
    }
}

fn finite_tag(ty: &Type) -> bool {
    match ty {
        Type::Union(parts) => parts.iter().all(finite_tag),
        Type::Nil
        | Type::Boolean
        | Type::Bool(_)
        | Type::Key(_)
        | Type::Str(_)
        | Type::Char(_)
        | Type::Sym(_) => true,
        _ => ty.exact_long_value().is_some(),
    }
}

fn narrow_keyword_identity(actual: &Type, key: &Type) -> Type {
    match actual {
        Type::Union(parts) => Type::union(parts.iter().map(|ty| narrow_keyword_identity(ty, key))),
        // Unlike a plain known keyword, this value witnesses its type parameter.
        Type::Parameter(_) => actual.clone(),
        _ => actual
            .known_intersection(key)
            .unwrap_or_else(|| key.clone()),
    }
}

fn distinct_keyword_hashes(tests: &BTreeSet<Type>) -> bool {
    // All-keyword JVM case tables check reference identity unless two test
    // constants have equal Util.hash and share a condp = collision bucket.
    let mut hashes = BTreeSet::new();
    !tests.is_empty()
        && tests.iter().all(|test| {
            let Type::Key(text) = test else {
                return false;
            };
            let Some(text) = text.strip_prefix(':').filter(|text| !text.starts_with(':')) else {
                return false;
            };
            let (namespace, name) = text
                .split_once('/')
                .filter(|(namespace, _)| !namespace.is_empty())
                .unwrap_or(("", text));
            // Keyword.hashCode = Symbol.hashCode + golden ratio constant.
            // Symbol.hashCode = Util.hashCombine(name.hashCode, Util.hash(ns)).
            let name = java_string_hash(name);
            let namespace = java_string_hash(namespace);
            const GOLDEN: i32 = -1_640_531_527;
            let mixed = namespace
                .wrapping_add(GOLDEN)
                .wrapping_add(name << 6)
                .wrapping_add(name >> 2);
            hashes.insert((name ^ mixed).wrapping_add(GOLDEN))
        })
}

fn java_string_hash(text: &str) -> i32 {
    text.encode_utf16().fold(0_i32, |hash, code_unit| {
        hash.wrapping_mul(31).wrapping_add(i32::from(code_unit))
    })
}
