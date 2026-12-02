//! Expansion of fixed-arity syntax templates. The template is data, never runtime code.
use std::cell::Cell;
use std::sync::Arc;

use parenox_frontend::reader::{Form, Kind, MAX_NESTING_DEPTH, Span};

use super::{Evaluation, RunError, Value, binding_name};

const MAX_EXPANSION_DEPTH: usize = 32;
const MAX_EXPANDED_FORMS: usize = 65_536;
const MAX_MACRO_ARITY: usize = 18;

#[derive(Default)]
pub(super) struct Expansion {
    depth: Cell<usize>,
    remaining: Cell<usize>,
}

pub(super) struct Guard<'a>(&'a Expansion);

impl Expansion {
    pub(super) fn enter(&self) -> Result<Guard<'_>, String> {
        let depth = self.depth.get();
        if depth == MAX_EXPANSION_DEPTH {
            return Err(format!(
                "Parenox macro expansion depth limit ({MAX_EXPANSION_DEPTH}) exceeded"
            ));
        }
        if depth == 0 {
            self.remaining.set(MAX_EXPANDED_FORMS);
        }
        self.depth.set(depth + 1);
        Ok(Guard(self))
    }
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        self.0.depth.set(self.0.depth.get() - 1);
    }
}

impl Guard<'_> {
    fn use_one(&self, depth: usize) -> Result<(), String> {
        if depth > MAX_NESTING_DEPTH {
            return Err("Parenox macro expansion syntax nesting limit exceeded".into());
        }
        let remaining =
            self.0.remaining.get().checked_sub(1).ok_or_else(|| {
                format!("Parenox macro expansion exceeds {MAX_EXPANDED_FORMS} forms")
            })?;
        self.0.remaining.set(remaining);
        Ok(())
    }

    pub(super) fn account(&self, form: &Form, depth: usize) -> Result<(), String> {
        self.use_one(depth)?;
        let children = match &form.kind {
            Kind::List(items)
            | Kind::Vector(items)
            | Kind::Set(items)
            | Kind::Map(items)
            | Kind::AutoNamespacedMap { entries: items, .. } => items.as_slice(),
            Kind::AnonymousFunction(f) => &f.body,
            Kind::Quote(form)
            | Kind::SyntaxQuote(form)
            | Kind::Unquote { form, .. }
            | Kind::Conditional { form, .. } => std::slice::from_ref(form.as_ref()),
            Kind::Metadata(meta, form) | Kind::Tagged(meta, form) => {
                self.account(meta, depth + 1)?;
                std::slice::from_ref(form.as_ref())
            }
            _ => &[],
        };
        for child in children {
            self.account(child, depth + 1)?;
        }
        Ok(())
    }
}

pub(super) struct TemplateMacro {
    arity: usize,
    template: Template,
}

pub(super) enum Rewrite<'a> {
    User(&'a str, Arc<TemplateMacro>),
    Thread(bool),
    SwapVolatile,
}

impl Rewrite<'_> {
    pub(super) fn expand(
        &self,
        guard: &Guard<'_>,
        args: &[Form],
        span: Span,
    ) -> Result<Form, (Span, String)> {
        match self {
            Self::User(name, template) => template
                .expand(name, guard, args, span)
                .map_err(|error| (span, error)),
            Self::SwapVolatile => {
                let form = swap_volatile(args, span)?;
                guard.account(&form, 0).map_err(|error| (span, error))?;
                Ok(form)
            }
            Self::Thread(first) => {
                let form = super::threading::expand(args, *first, span)
                    .map_err(|error| (error.span, error.message.into()))?;
                guard.account(&form, 0).map_err(|error| (span, error))?;
                Ok(form)
            }
        }
    }
}

pub(super) struct SwapVolatile<'a> {
    target: &'a Form,
    function: &'a Form,
    extra: &'a [Form],
}

impl<'a> SwapVolatile<'a> {
    pub(super) fn parse(args: &'a [Form], span: Span) -> Result<Self, (Span, String)> {
        let [target, function, extra @ ..] = args else {
            return Err((
                span,
                "vswap! requires a volatile expression and a function".into(),
            ));
        };
        // The JVM macro attaches a type hint to the first occurrence of target;
        // literal scalars do not carry metadata and fail before any evaluation.
        if matches!(
            target.without_metadata().kind,
            Kind::Nil
                | Kind::Bool(_)
                | Kind::Number
                | Kind::SymbolicNumber(_)
                | Kind::Keyword(_)
                | Kind::String(_)
                | Kind::Utf16String(_)
                | Kind::Character(_)
                | Kind::Regex { .. }
        ) {
            return Err((
                target.span,
                "vswap! requires a target form that can carry metadata".into(),
            ));
        }
        Ok(Self {
            target,
            function,
            extra,
        })
    }
}

fn swap_volatile(args: &[Form], span: Span) -> Result<Form, (Span, String)> {
    let SwapVolatile {
        target,
        function,
        extra,
    } = SwapVolatile::parse(args, span)?;
    let symbol = |name: &str| Form {
        kind: Kind::Symbol(name.into()),
        span,
    };
    let snapshot = Form {
        kind: Kind::List(vec![symbol("clojure.core/deref"), target.clone()]),
        span: target.span,
    };
    let mut call = Vec::with_capacity(extra.len() + 2);
    call.push(function.clone());
    call.push(snapshot);
    call.extend_from_slice(extra);
    // The reset receiver is evaluated first and the snapshot source second.
    // Ordinary call lowering evaluates the function expression before its
    // arguments, and a failed callback never reaches the reset.
    Ok(Form {
        kind: Kind::List(vec![
            symbol("clojure.core/vreset!"),
            target.clone(),
            Form {
                kind: Kind::List(call),
                span,
            },
        ]),
        span,
    })
}

enum Template {
    Arg(usize),
    List(Vec<Template>),
    Literal(Form),
}

impl TemplateMacro {
    pub(super) fn define(
        eval: &Evaluation<'_, '_, '_>,
        signature: &[Form],
        span: Span,
    ) -> Result<Self, RunError> {
        let signature = match signature {
            [doc, rest @ ..] if matches!(doc.kind, Kind::String(_)) => rest,
            _ => signature,
        };
        let [params, body] = signature else {
            return Err(eval.error(
                span,
                "Parenox defmacro requires one fixed parameter vector and one template expression",
            ));
        };
        let Kind::Vector(params_vec) = &params.kind else {
            return Err(eval.error(
                params.span,
                "Parenox defmacro requires a fixed parameter vector",
            ));
        };
        if params_vec.len() > MAX_MACRO_ARITY {
            return Err(eval.error(
                params.span,
                format!("Parenox supports up to {MAX_MACRO_ARITY} macro parameters"),
            ));
        }
        let mut names = Vec::new();
        for param in params_vec {
            let name = binding_name(param)
                .filter(|name| !matches!(*name, "&form" | "&env"))
                .ok_or_else(|| eval.error(param.span, "Parenox defmacro requires plain fixed parameters; &form and &env are unsupported"))?;
            if names.contains(&name) {
                return Err(eval.error(param.span, format!("Duplicate macro parameter {name}")));
            }
            names.push(name);
        }
        let use_list = !names.contains(&"list") && eval.core_name("list") == Some("list");
        let template = compile(eval, body, &names, use_list)?;
        Ok(Self {
            arity: names.len(),
            template,
        })
    }

    pub(super) fn expand(
        &self,
        name: &str,
        guard: &Guard<'_>,
        args: &[Form],
        span: Span,
    ) -> Result<Form, String> {
        if args.len() != self.arity {
            return Err(format!(
                "Wrong number of macro args ({}) passed to {name}: expected {}",
                args.len(),
                self.arity
            ));
        }
        self.template.expand(guard, args, span, 0)
    }
}

impl Template {
    fn expand(
        &self,
        guard: &Guard<'_>,
        args: &[Form],
        span: Span,
        depth: usize,
    ) -> Result<Form, String> {
        match self {
            Self::Arg(index) => {
                guard.account(&args[*index], depth)?;
                Ok(args[*index].clone())
            }
            Self::Literal(form) => {
                guard.account(form, depth)?;
                let mut form = form.clone();
                relocate(&mut form, span);
                Ok(form)
            }
            Self::List(items) => {
                guard.use_one(depth)?;
                let items = items
                    .iter()
                    .map(|item| item.expand(guard, args, span, depth + 1))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Form {
                    kind: Kind::List(items),
                    span,
                })
            }
        }
    }
}

fn compile(
    eval: &Evaluation<'_, '_, '_>,
    form: &Form,
    params: &[&str],
    use_list: bool,
) -> Result<Template, RunError> {
    match &form.kind {
        Kind::Symbol(name) => {
            if let Some(index) = params.iter().position(|value| *value == name) {
                return Ok(Template::Arg(index));
            }
        }
        Kind::Quote(data) => return literal(eval, data, true).map(Template::Literal),
        Kind::List(items) => match &items[..] {
            [] => return Ok(Template::List(Vec::new())),
            [head, data] if op(head, "quote") => {
                return literal(eval, data, true).map(Template::Literal);
            }
            [head, rest @ ..]
                if op(head, "clojure.core/list") || (use_list && op(head, "list")) =>
            {
                let items = rest
                    .iter()
                    .map(|item| compile(eval, item, params, use_list))
                    .collect::<Result<Vec<_>, _>>()?;
                return Ok(Template::List(items));
            }
            _ => {}
        },
        Kind::Nil | Kind::Bool(_) | Kind::String(_) | Kind::Keyword(_) => {
            return literal(eval, form, false).map(Template::Literal);
        }
        _ => {}
    }
    Err(eval.error(
        form.span,
        "Unsupported macro template; use raw parameters, list, quote or inert literals",
    ))
}

fn op(form: &Form, name: &str) -> bool {
    matches!(&form.kind, Kind::Symbol(symbol) if symbol == name)
}

fn literal(eval: &Evaluation<'_, '_, '_>, form: &Form, quoted: bool) -> Result<Form, RunError> {
    let children = |forms: &[Form]| {
        forms
            .iter()
            .map(|form| literal(eval, form, true))
            .collect::<Result<Vec<_>, _>>()
    };
    let kind = match &form.kind {
        Kind::Keyword(name) if name.starts_with("::") => match eval.scalar(form)? {
            value @ Value::Keyword { .. } => Kind::Keyword(value.to_string()),
            _ => unreachable!("keyword literal"),
        },
        Kind::Nil | Kind::Bool(_) | Kind::String(_) | Kind::Keyword(_) => form.kind.clone(),
        Kind::Symbol(_) if quoted => form.kind.clone(),
        Kind::List(forms) if quoted => Kind::List(children(forms)?),
        Kind::Vector(forms) if quoted => Kind::Vector(children(forms)?),
        Kind::Map(forms) if quoted => Kind::Map(children(forms)?),
        Kind::Quote(form) if quoted => Kind::Quote(Box::new(literal(eval, form, true)?)),
        _ => return Err(eval.error(form.span, "Unsupported macro template literal")),
    };
    Ok(Form {
        kind,
        span: form.span,
    })
}

fn relocate(form: &mut Form, span: Span) {
    form.span = span;
    match &mut form.kind {
        Kind::List(items) | Kind::Vector(items) | Kind::Map(items) => {
            for item in items {
                relocate(item, span);
            }
        }
        Kind::Quote(form) => relocate(form, span),
        _ => {}
    }
}
