//! Evidence for private, ordinary JVM functions in single-step `->>` forms.

use std::collections::{BTreeMap, BTreeSet};

use parenox_frontend::reader::{Form, Kind};

use super::{WrittenNames, strip_first};

// Clojure/JVM Compiler.MAX_POSITIONAL_ARITY.
pub(super) const MAX_POSITIONAL_ARITY: usize = 20;

#[derive(Default)]
pub(super) struct LocalFunctions<'a>(BTreeMap<&'a str, Definition>);

struct Definition {
    binder: usize,
    end: usize,
    arity: usize,
}

impl<'a> LocalFunctions<'a> {
    pub(super) fn candidates(forms: &'a [Form]) -> Self {
        Self(
            forms
                .iter()
                .filter_map(|form| {
                    let (head, name, params) = function_parts(form)?;
                    if !matches!(head, "defn-" | "clojure.core/defn-")
                        || params.len() > MAX_POSITIONAL_ARITY
                    {
                        return None;
                    }
                    // Parameter bindings with metadata, destructuring or & are
                    // outside this fixed-arity proof.
                    let mut distinct = BTreeSet::new();
                    for param in params {
                        if !distinct.insert(simple_symbol(param)?) {
                            return None;
                        }
                    }
                    Some((
                        simple_symbol(name).filter(|name| !compiler_special(name))?,
                        Definition {
                            binder: name.span.start.offset,
                            end: form.span.end.offset,
                            arity: params.len(),
                        },
                    ))
                })
                .collect(),
        )
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    pub(super) fn written(&mut self, name: &str, offset: usize) {
        // The known binder is the sole allowed non-head occurrence. This
        // conservatively rejects duplicate definitions, refers, lexical
        // shadows, and visible Var writes, including qualified spellings.
        if self
            .0
            .get(name)
            .is_some_and(|definition| definition.binder != offset)
        {
            self.0.remove(name);
        }
    }

    pub(super) fn threaded_args<'forms>(
        &self,
        step: &'forms Form,
        offset: usize,
    ) -> Option<&'forms [Form]> {
        let Kind::List(items) = &step.kind else {
            return None;
        };
        let (head, args) = items.split_first()?;
        let definition = self.0.get(simple_symbol(head)?)?;
        (definition.end <= offset && definition.arity == args.len() + 1).then_some(args)
    }
}

pub(super) fn stock_top_level(form: &Form, names: &WrittenNames<'_>) -> bool {
    if let Some((head, _, _)) = function_parts(form) {
        return matches!(names.core_name(head), Some("defn" | "defn-"));
    }
    // The usual compiler diagnostic flag does not write a function Var.
    reflection_flag(form)
}

pub(super) fn reflection_flag(form: &Form) -> bool {
    let Kind::List(items) = &form.kind else {
        return false;
    };
    matches!(items.as_slice(), [head, target, value]
        if head.symbol() == Some("set!")
            && matches!(&target.kind, Kind::Symbol(name) if name == "*warn-on-reflection*")
            && matches!(value.kind, Kind::Bool(_)))
}

pub(super) fn simple_symbol(form: &Form) -> Option<&str> {
    let Kind::Symbol(name) = &form.kind else {
        return None;
    };
    (name != "&" && !name.contains(['/', '.'])).then_some(name)
}

fn compiler_special(name: &str) -> bool {
    // Compiler.specials on the pinned JVM, excluding qualified spellings
    // and syntax already rejected by simple_symbol. A Var with the same
    // name does not override the special form at a bare call head.
    matches!(
        name,
        "case*"
            | "catch"
            | "def"
            | "deftype*"
            | "do"
            | "finally"
            | "fn*"
            | "if"
            | "let*"
            | "letfn*"
            | "loop*"
            | "monitor-enter"
            | "monitor-exit"
            | "new"
            | "quote"
            | "recur"
            | "reify*"
            | "set!"
            | "throw"
            | "try"
            | "var"
    )
}

fn function_parts(form: &Form) -> Option<(&str, &Form, &[Form])> {
    let Kind::List(items) = &form.kind else {
        return None;
    };
    let [head, name, tail @ ..] = items.as_slice() else {
        return None;
    };
    let Kind::Symbol(head) = &head.kind else {
        return None;
    };
    simple_symbol(name)?;
    let [params, _, ..] = strip_first(tail, Form::is_string) else {
        return None;
    };
    // Reject name metadata, declaration attr maps and multi-arity forms.
    // In particular :inline or :macro can suppress argument evaluation.
    let Kind::Vector(params) = &params.kind else {
        return None;
    };
    Some((head, name, params))
}
