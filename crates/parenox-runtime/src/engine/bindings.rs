//! Binding forms shared by the script evaluator and the VM.
use parenox_frontend::reader::{Form, Kind, Span};

use super::{Value, binding_name};

type SyntaxError = (Span, String);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BindingForm {
    Let,
    RawLet,
    Loop,
}

impl BindingForm {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Let => "let",
            Self::RawLet => "let*",
            Self::Loop => "loop",
        }
    }

    pub(super) fn pattern(self, form: &Form) -> Result<Pattern<'_>, SyntaxError> {
        match self {
            Self::Let => Pattern::parse(form, "let"),
            Self::RawLet | Self::Loop => binding_name(form)
                .map(Pattern::Symbol)
                .ok_or_else(|| (form.span, "Parenox requires simple symbol bindings".into())),
        }
    }
}

pub(super) struct ConditionalLet<'a> {
    pub(super) init: &'a Form,
    pub(super) then: &'a [Form],
    pub(super) otherwise: &'a [Form],
    pub(super) pattern_span: Span,
    pub(super) pattern: Pattern<'a>,
}

impl<'a> ConditionalLet<'a> {
    pub(super) fn parse(name: &str, args: &'a [Form], span: Span) -> Result<Self, SyntaxError> {
        let Some((binding, body)) = args.split_first() else {
            let message = if name == "if-let" {
                "if-let requires a binding vector and then branch"
            } else {
                "when-let requires a binding vector"
            };
            return Err((span, message.into()));
        };
        let (then, otherwise) = if name == "if-let" {
            if body.is_empty() {
                return Err((
                    span,
                    "if-let requires a binding vector and then branch".into(),
                ));
            }
            if body.len() > 2 {
                return Err((body[2].span, "if-let allows only one else branch".into()));
            }
            body.split_at(1)
        } else {
            (body, &[][..])
        };
        let Some([pattern, init]) = binding.vector() else {
            return Err((
                binding.span,
                format!("{name} requires [binding initializer]"),
            ));
        };
        Ok(Self {
            init,
            then,
            otherwise,
            pattern_span: pattern.span,
            pattern: Pattern::parse(pattern, name)?,
        })
    }
}

pub(super) struct LetFn<'a> {
    pub(super) members: Vec<LetFnMember<'a>>,
    pub(super) body: &'a [Form],
}

pub(super) struct LetFnMember<'a> {
    pub(super) name: &'a str,
    pub(super) span: Span,
    pub(super) forms: &'a [Form],
}

impl<'a> LetFn<'a> {
    pub(super) fn parse(args: &'a [Form], span: Span) -> Result<Self, SyntaxError> {
        let Some((bindings, body)) = args.split_first() else {
            return Err((span, "letfn requires a binding vector".into()));
        };
        let Some(bindings) = bindings.vector() else {
            return Err((bindings.span, "letfn requires a binding vector".into()));
        };
        let mut members = Vec::with_capacity(bindings.len());
        for member in bindings {
            let forms = match &member.kind {
                Kind::List(forms) | Kind::Vector(forms) => forms,
                _ => return Err((member.span, "letfn requires function declarations".into())),
            };
            let name = forms
                .first()
                .ok_or_else(|| (member.span, "letfn requires a function name".into()))?;
            let name = binding_name(name).ok_or_else(|| {
                (
                    name.span,
                    "Parenox letfn requires simple symbol names".into(),
                )
            })?;
            members.push(LetFnMember {
                name,
                span: member.span,
                forms,
            });
        }
        Ok(Self { members, body })
    }
}

pub(super) enum Pattern<'a> {
    Symbol(&'a str),
    Vector {
        fixed: &'a [Form],
        rest: Option<&'a str>,
        alias: Option<&'a str>,
    },
}

impl<'a> Pattern<'a> {
    pub(super) fn parse(pattern: &'a Form, context: &str) -> Result<Self, SyntaxError> {
        if let Some(name) = binding_name(pattern) {
            return Ok(Self::Symbol(name));
        }
        let Kind::Vector(items) = &pattern.kind else {
            return Err((
                pattern.span,
                format!("Parenox {context} requires a simple symbol or flat vector binding"),
            ));
        };
        let invalid = |form: &Form| {
            (
                form.span,
                format!("Parenox {context} vector binding requires simple symbol names"),
            )
        };
        let alias_marker = items.iter().position(|form| form.keyword() == Some(":as"));
        let (items, alias) = if let Some(index) = alias_marker {
            let [alias] = &items[index + 1..] else {
                return Err((
                    items[index].span,
                    format!("Parenox {context} vector binding requires one final name after :as"),
                ));
            };
            let name = binding_name(alias).ok_or_else(|| invalid(alias))?;
            (&items[..index], Some(name))
        } else {
            (items.as_slice(), None)
        };
        let rest_marker = items.iter().position(|form| form.symbol() == Some("&"));
        let (fixed, rest) = if let Some(index) = rest_marker {
            let [rest] = &items[index + 1..] else {
                return Err((
                    items[index].span,
                    format!("Parenox {context} vector binding requires one final name after &"),
                ));
            };
            let name = binding_name(rest).ok_or_else(|| invalid(rest))?;
            (&items[..index], Some(name))
        } else {
            (items, None)
        };
        if let Some(form) = fixed.iter().find(|form| binding_name(form).is_none()) {
            return Err(invalid(form));
        }
        Ok(Self::Vector { fixed, rest, alias })
    }

    pub(super) fn names(&self) -> impl Iterator<Item = &'a str> {
        let (name, fixed, rest, alias) = match *self {
            Self::Symbol(name) => (Some(name), &[][..], None, None),
            Self::Vector { fixed, rest, alias } => (None, fixed, rest, alias),
        };
        name.into_iter()
            .chain(
                fixed
                    .iter()
                    .map(|form| binding_name(form).expect("validated binding name")),
            )
            .chain(rest)
            .chain(alias)
    }

    pub(super) fn shape(&self) -> Shape {
        match self {
            Self::Symbol(_) => Shape::Symbol,
            Self::Vector { fixed, rest, alias } => Shape::Vector {
                fixed: fixed.len(),
                rest: rest.is_some(),
                alias: alias.is_some(),
            },
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Shape {
    Symbol,
    Vector {
        fixed: usize,
        rest: bool,
        alias: bool,
    },
}

impl Shape {
    pub(super) fn unpack(self, value: Value, mut bind: impl FnMut(Value)) -> Result<(), String> {
        let Self::Vector { fixed, rest, alias } = self else {
            bind(value);
            return Ok(());
        };
        if fixed == 0 && !rest {
            // Neither [] nor [:as name] needs to inspect the initializer.
            if alias {
                bind(value);
            }
            return Ok(());
        }
        let sequence = match &value {
            Value::Nil => None,
            Value::List(items) | Value::Vector(items) | Value::MapEntry(items) => Some(items),
            _ => {
                return Err(
                    "Parenox vector binding supports nil, lists, vectors and map entries".into(),
                );
            }
        };
        let items = sequence.map_or(&[][..], |items| items.items());
        for index in 0..fixed {
            bind(items.get(index).cloned().unwrap_or(Value::Nil));
        }
        if rest {
            bind(
                sequence
                    .and_then(|items| items.nonempty_suffix(fixed))
                    .map_or(Value::Nil, Value::List),
            );
        }
        if alias {
            bind(value);
        }
        Ok(())
    }
}
