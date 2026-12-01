//! Compiler classes for simple loops; flow types still follow each iteration.
use std::collections::BTreeMap;
use std::sync::Arc;

use super::{Checker, Env, Form, Kind, raw_local_symbol};
use crate::checker::jvm_primitives::{JvmPrimitive, JvmValueClass};
use crate::checker::model::DeclaredValue;
use crate::core_names::CoreBinding;

pub(super) const MAX_SLOTS: usize = 64;

#[derive(Clone, Copy)]
enum Operand<'a> {
    Slot(usize),
    NumericSlot(usize),
    Class(&'a str),
    Nil,
    Unknown,
}

type Locals<'a> = BTreeMap<&'a str, Operand<'a>>;

pub(super) struct LoopClass {
    pub(super) descriptor: Arc<str>,
    alias_of: Option<usize>,
}

impl LoopClass {
    pub(super) fn new(descriptor: &str) -> Self {
        let descriptor = match descriptor {
            "I" => "J",
            "F" => "D",
            descriptor => descriptor,
        };
        Self {
            descriptor: descriptor.into(),
            alias_of: None,
        }
    }

    pub(super) fn alias(&self, slot: usize) -> Self {
        Self {
            descriptor: self.descriptor.clone(),
            alias_of: Some(slot),
        }
    }
}

pub(super) fn retain_stable(
    checker: &Checker<'_>,
    env: &Env,
    bindings: &[[Form; 2]],
    body: &[Form],
    classes: &mut [Option<LoopClass>],
) {
    let locals = bindings
        .iter()
        .enumerate()
        .filter_map(|(slot, [pattern, _])| Some((pattern.symbol()?, Operand::Slot(slot))))
        .collect();
    let mut recurs = Vec::new();
    if let Some(last) = body.last()
        && !tail_recurs(checker, env, &locals, last, classes.len(), &mut recurs)
    {
        classes.iter_mut().for_each(|class| *class = None);
        return;
    }

    // Losing the class of one slot may invalidate another slot fed by its
    // alias. Recompute until all surviving classes agree with every recur.
    loop {
        let mut changed = false;
        // JVM reanalyzes later initializers if an earlier slot was boxed.
        for index in 0..classes.len() {
            if classes[index]
                .as_ref()
                .and_then(|class| class.alias_of)
                .is_some_and(|earlier| classes[earlier].is_none())
            {
                classes[index] = None;
                changed = true;
            }
        }
        for args in &recurs {
            for (index, arg) in args.iter().enumerate() {
                let Some(expected) = slot_descriptor(classes, index) else {
                    continue;
                };
                let compatible = match *arg {
                    Operand::Nil => expected.starts_with(['[', 'L']),
                    Operand::Slot(slot) => slot_descriptor(classes, slot)
                        .is_some_and(|actual| accepts_recur(expected, actual)),
                    Operand::NumericSlot(slot) => slot_descriptor(classes, slot)
                        .filter(|actual| matches!(*actual, "J" | "D"))
                        .is_some_and(|actual| accepts_recur(expected, actual)),
                    Operand::Class(actual) => accepts_recur(expected, actual),
                    Operand::Unknown => false,
                };
                if !compatible {
                    changed = true;
                    classes[index] = None;
                }
            }
        }
        if !changed {
            break;
        }
    }
}

fn slot_descriptor(classes: &[Option<LoopClass>], index: usize) -> Option<&str> {
    classes[index]
        .as_ref()
        .map(|class| class.descriptor.as_ref())
}

fn accepts_recur(expected: &str, actual: &str) -> bool {
    expected == actual || matches!((expected, actual), ("J", "I") | ("D", "F"))
}

fn tail_recurs<'a>(
    checker: &Checker<'_>,
    env: &'a Env,
    locals: &Locals<'a>,
    form: &'a Form,
    arity: usize,
    recurs: &mut Vec<Vec<Operand<'a>>>,
) -> bool {
    let Kind::List(items) = &form.without_metadata().kind else {
        return true;
    };
    let Some((head, args)) = items.split_first() else {
        return true;
    };
    let Some(name) = head.symbol() else {
        // A computed operator invokes a function, not a macro.
        return true;
    };
    let body = |forms: &'a [Form], scope: &Locals<'a>, recurs: &mut Vec<Vec<Operand<'a>>>| {
        forms
            .last()
            .is_none_or(|last| tail_recurs(checker, env, scope, last, arity, recurs))
    };
    match name {
        "recur" => {
            if args.len() != arity {
                return false;
            }
            recurs.push(
                args.iter()
                    .map(|arg| operand(checker, env, locals, arg))
                    .collect(),
            );
            return true;
        }
        // The JVM analyzes both arms, even when one is unreachable at runtime.
        "if" => {
            return matches!(args.len(), 2 | 3)
                && args[1..]
                    .iter()
                    .all(|arm| tail_recurs(checker, env, locals, arm, arity, recurs));
        }
        "do" => return body(args, locals, recurs),
        "fn*" | "loop*" | "try" | "quote" | "new" | "." => return true,
        _ => {}
    }
    let stock = if name == "let*" {
        None
    } else {
        if locals.contains_key(name) || env.contains_key(name) {
            return true;
        }
        checker.standard_core_name(head, env).filter(|resolved| {
            checker
                .model
                .standard_core_binding(name, resolved, checker.globals)
                .is_some()
        })
    };
    match (name, stock.as_deref()) {
        ("let*", _) | (_, Some("clojure.core/let")) => {
            let Some((pairs, forms)) = args.split_first() else {
                return false;
            };
            let Some(pairs) = pairs.vector() else {
                return false;
            };
            let (pairs, remainder) = pairs.as_chunks::<2>();
            if !remainder.is_empty() {
                return false;
            }
            let mut scope = locals.clone();
            for [pattern, init] in pairs {
                let Some(name) = raw_local_symbol(pattern) else {
                    return false;
                };
                let class = if pattern.metadata(":tag").is_some() {
                    Operand::Unknown
                } else {
                    operand(checker, env, &scope, init)
                };
                scope.insert(name, class);
            }
            body(forms, &scope, recurs)
        }
        (_, Some("clojure.core/fn" | "clojure.core/loop")) => true,
        (_, Some("clojure.core/when" | "clojure.core/when-not")) if !args.is_empty() => {
            body(&args[1..], locals, recurs)
        }
        (_, Some(resolved)) => {
            checker
                .model
                .standard_core_binding(name, resolved, checker.globals)
                == Some(CoreBinding::Var)
        }
        _ => {
            // An unexpanded macro could add a recur that isn't in the source.
            !matches!(
                checker
                    .model
                    .declared_value(name, checker.globals, head.span.start.offset),
                Some(
                    DeclaredValue::Macro(_)
                        | DeclaredValue::OpaqueMacro
                        | DeclaredValue::PrivateMacro
                )
            ) && !checker.model.has_unavailable_wildcard_scope(name)
                && if name.contains('/') {
                    checker.model.known_java_member(name, checker.globals)
                } else {
                    name.starts_with('.') || name.ends_with('.')
                }
        }
    }
}

fn operand<'a>(
    checker: &Checker<'_>,
    env: &'a Env,
    locals: &Locals<'a>,
    form: &'a Form,
) -> Operand<'a> {
    if form.metadata(":tag").is_some() {
        return Operand::Unknown;
    }
    match &form.without_metadata().kind {
        Kind::Symbol(name) | Kind::AnonymousArgument(name) => {
            if let Some(class) = locals.get(name.as_str()) {
                return *class;
            }
            if let Some(descriptor) = env
                .get(name)
                .and_then(|value| checker.java_expression_descriptor(form, value, env))
            {
                return Operand::Class(descriptor);
            }
        }
        Kind::Nil => return Operand::Nil,
        Kind::String(_) | Kind::Utf16String(_) => return Operand::Class("Ljava/lang/String;"),
        Kind::Bool(_) => return Operand::Class("Ljava/lang/Boolean;"),
        Kind::Character(_) => return Operand::Class("Ljava/lang/Character;"),
        Kind::Number | Kind::SymbolicNumber(_) => {}
        Kind::List(items) => {
            let [head, argument] = items.as_slice() else {
                return Operand::Unknown;
            };
            if head.symbol().is_some_and(|name| locals.contains_key(name)) {
                return Operand::Unknown;
            }
            // A stock cast has a fixed compiler class, independent of input.
            return match checker.standard_core_name(head, env).as_deref() {
                Some("clojure.core/byte") => Operand::Class("B"),
                Some("clojure.core/short") => Operand::Class("S"),
                Some("clojure.core/char") => Operand::Class("C"),
                Some("clojure.core/int") => Operand::Class("I"),
                Some("clojure.core/long") => Operand::Class("J"),
                Some("clojure.core/float") => Operand::Class("F"),
                Some("clojure.core/double") => Operand::Class("D"),
                Some("clojure.core/boolean") => Operand::Class("Z"),
                Some("clojure.core/inc" | "clojure.core/dec") => {
                    match operand(checker, env, locals, argument) {
                        Operand::Class(descriptor @ ("J" | "D")) => Operand::Class(descriptor),
                        Operand::Slot(slot) | Operand::NumericSlot(slot) => {
                            Operand::NumericSlot(slot)
                        }
                        _ => Operand::Unknown,
                    }
                }
                _ => Operand::Unknown,
            };
        }
        _ => return Operand::Unknown,
    }
    match checker.compiler_value_class(form, env) {
        JvmValueClass::Primitive(primitive) => Operand::Class(match primitive {
            JvmPrimitive::Byte => "B",
            JvmPrimitive::Short => "S",
            JvmPrimitive::Char => "C",
            JvmPrimitive::Int => "I",
            JvmPrimitive::Long => "J",
            JvmPrimitive::Float => "F",
            JvmPrimitive::Double => "D",
        }),
        _ => Operand::Unknown,
    }
}
