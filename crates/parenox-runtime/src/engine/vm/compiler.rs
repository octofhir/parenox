//! Lower shared reader forms to instructions with resolved lexical slots.
use std::sync::Arc;

use parenox_frontend::reader::{Form, Kind, Span};

use super::{
    Arity, Builtin, Evaluation, Function, GroupPrototype, Instruction, Method, Op, Prototype,
    RecurTarget, RunError, Slot, Value,
};
use crate::engine::{
    binding_name,
    bindings::{BindingForm, ConditionalLet, LetFn, LetFnMember, Pattern, Shape},
    deferred_body, java,
    macros::Rewrite,
    map_pairs, recur, symbol_location,
};

const MAX_ARITY: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Parameters {
    Symbols,
    Destructure,
}

trait Lexical {
    fn lookup(&mut self, name: &str) -> Option<Slot>;
}

struct Outer<'a>(&'a [(String, Value)]);

impl Lexical for Outer<'_> {
    fn lookup(&mut self, name: &str) -> Option<Slot> {
        self.0
            .iter()
            .rposition(|(local, _)| local == name)
            .map(Slot::Local)
    }
}

pub(in crate::engine) fn compile<'a>(
    eval: &Evaluation<'a, '_, '_>,
    span: Span,
    forms: &[Form],
    var: Option<&'a str>,
) -> Result<Value, RunError> {
    compile_with(eval, span, forms, var, Parameters::Destructure)
}

pub(in crate::engine) fn compile_raw<'a>(
    eval: &Evaluation<'a, '_, '_>,
    span: Span,
    forms: &[Form],
    var: Option<&'a str>,
) -> Result<Value, RunError> {
    compile_with(eval, span, forms, var, Parameters::Symbols)
}

fn compile_with<'a>(
    eval: &Evaluation<'a, '_, '_>,
    span: Span,
    forms: &[Form],
    var: Option<&'a str>,
    parameters: Parameters,
) -> Result<Value, RunError> {
    let cx = Context {
        eval,
        path: eval.path.into(),
        var,
    };
    cx.function(&mut Outer(&eval.locals), span, forms, var, parameters)?
        .instantiate(|slot| match slot {
            Slot::Local(index) => eval.locals[index].1.clone(),
            _ => unreachable!("outer evaluator only exposes local slots"),
        })
        .ok_or_else(|| eval.error(span, super::nesting_limit()))
}

pub(in crate::engine) fn bind_letfn(
    eval: &Evaluation<'_, '_, '_>,
    members: &[LetFnMember<'_>],
    span: Span,
) -> Result<Vec<Value>, RunError> {
    let cx = Context {
        eval,
        path: eval.path.into(),
        var: None,
    };
    cx.group(&mut Outer(&eval.locals), members)?
        .instantiate(|slot| match slot {
            Slot::Local(index) => eval.locals[index].1.clone(),
            _ => unreachable!("outer evaluator only exposes local slots"),
        })
        .ok_or_else(|| eval.error(span, super::nesting_limit()))
}

struct GroupScope<'a, 'borrow> {
    members: &'borrow [LetFnMember<'a>],
    enclosing: &'borrow mut dyn Lexical,
}

impl Lexical for GroupScope<'_, '_> {
    fn lookup(&mut self, name: &str) -> Option<Slot> {
        self.members
            .iter()
            .rposition(|member| member.name == name)
            .map(Slot::Peer)
            .or_else(|| self.enclosing.lookup(name))
    }
}

struct Context<'a, 'eval, 'session, 'log> {
    eval: &'eval Evaluation<'a, 'session, 'log>,
    path: Arc<str>,
    // This Var is installed by the surrounding def/defn, not captured.
    var: Option<&'a str>,
}

impl<'a> Context<'a, '_, '_, '_> {
    fn group(
        &self,
        enclosing: &mut dyn Lexical,
        members: &[LetFnMember<'_>],
    ) -> Result<GroupPrototype, RunError> {
        let mut group = GroupScope { members, enclosing };
        let mut prototypes = Vec::with_capacity(members.len());
        for member in members {
            self.eval.deadline.check()?;
            prototypes.push(self.function(
                &mut group,
                member.span,
                member.forms,
                None,
                Parameters::Destructure,
            )?);
        }
        Ok(GroupPrototype(prototypes))
    }

    fn function(
        &self,
        enclosing: &mut dyn Lexical,
        span: Span,
        forms: &[Form],
        var: Option<&str>,
        parameters: Parameters,
    ) -> Result<Prototype, RunError> {
        let (this, forms) = match forms {
            [name, remaining @ ..] if name.symbol().is_some() => {
                let name = binding_name(name).ok_or_else(|| {
                    self.eval
                        .error(name.span, "fn requires a simple symbol name")
                })?;
                (Some(name), remaining)
            }
            _ => (None, forms),
        };
        let Some(head) = forms.first() else {
            return Err(self.eval.error(span, "fn requires a parameter vector"));
        };
        let (first, overloads) = match &head.kind {
            Kind::Vector(_) => (forms, &[][..]),
            Kind::List(first) => (&first[..], &forms[1..]),
            _ => {
                return Err(self
                    .eval
                    .error(head.span, "fn requires a parameter vector or arity clauses"));
            }
        };
        let mut compiler = Compiler {
            cx: self,
            enclosing,
            code: Vec::new(),
            locals: Vec::new(),
            local_count: 0,
            captures: Vec::new(),
            recur_target: None,
        };
        let first = compiler.method(first, head.span, this, std::iter::empty(), parameters)?;
        let mut methods = Vec::<Method>::new();
        for overload in overloads {
            let Kind::List(clause) = &overload.kind else {
                return Err(self
                    .eval
                    .error(overload.span, "fn requires an arity clause"));
            };
            let previous = std::iter::once(first).chain(methods.iter().copied());
            methods.push(compiler.method(clause, overload.span, this, previous, parameters)?);
        }
        Ok(Prototype {
            captures: compiler
                .captures
                .into_iter()
                .map(|(_, slot)| slot)
                .collect(),
            function: Arc::new(Function {
                name: this.or(var).unwrap_or("<anonymous>").into(),
                path: self.path.clone(),
                first,
                overloads: methods,
                code: compiler.code,
            }),
        })
    }
}

fn check_overload(arity: Arity, previous: Arity) -> Result<(), &'static str> {
    match (arity, previous) {
        (Arity::Fixed(a), Arity::Fixed(b)) if a == b => {
            Err("Can't have 2 overloads with same arity")
        }
        (Arity::Variadic(_), Arity::Variadic(_)) => Err("Can't have more than 1 variadic overload"),
        (Arity::Fixed(fixed), Arity::Variadic(variadic))
        | (Arity::Variadic(variadic), Arity::Fixed(fixed))
            if fixed > variadic =>
        {
            Err("Can't have fixed arity function with more params than variadic function")
        }
        _ => Ok(()),
    }
}

struct Compiler<'a, 'borrow, 'eval, 'session, 'log> {
    cx: &'borrow Context<'a, 'eval, 'session, 'log>,
    enclosing: &'borrow mut dyn Lexical,
    code: Vec<Instruction>,
    locals: Vec<(String, Slot)>,
    local_count: usize,
    captures: Vec<(Arc<str>, Slot)>,
    recur_target: Option<RecurTarget>,
}

impl Lexical for Compiler<'_, '_, '_, '_, '_> {
    fn lookup(&mut self, name: &str) -> Option<Slot> {
        if let Some((_, slot)) = self.locals.iter().rev().find(|(local, _)| local == name) {
            return Some(*slot);
        }
        if let Some(index) = self
            .captures
            .iter()
            .position(|(local, _)| local.as_ref() == name)
        {
            return Some(Slot::Capture(index));
        }
        let source = self.enclosing.lookup(name)?;
        let slot = Slot::Capture(self.captures.len());
        self.captures.push((name.into(), source));
        Some(slot)
    }
}

enum Name {
    Lexical(Slot),
    Global(Arc<str>, Arc<str>),
    Builtin(Builtin),
}

impl Name {
    fn load(self) -> Op {
        match self {
            Self::Lexical(slot) => Op::Load(slot),
            Self::Global(namespace, name) => Op::Global(namespace, name),
            Self::Builtin(builtin) => Op::Constant(Value::Builtin(builtin)),
        }
    }
}

impl<'a> Compiler<'a, '_, '_, '_, '_> {
    fn method(
        &mut self,
        forms: &[Form],
        span: Span,
        this: Option<&str>,
        previous: impl Iterator<Item = Method>,
        parameters: Parameters,
    ) -> Result<Method, RunError> {
        let eval = self.cx.eval;
        let Some((params, body)) = forms.split_first() else {
            return Err(eval.error(span, "fn requires a parameter vector"));
        };
        let Kind::Vector(params_vec) = &params.kind else {
            return Err(eval.error(params.span, "fn requires a parameter vector"));
        };
        let (required, rest) = match params_vec
            .iter()
            .position(|param| matches!(&param.kind, Kind::Symbol(name) if name == "&"))
        {
            Some(marker) => {
                let [rest] = &params_vec[marker + 1..] else {
                    return Err(eval.error(
                        params_vec[marker].span,
                        "Parenox requires exactly one rest parameter after &",
                    ));
                };
                (&params_vec[..marker], Some(rest))
            }
            None => (&params_vec[..], None),
        };
        if required.len() > MAX_ARITY {
            return Err(eval.error(params.span, "Parenox supports up to 20 fixed parameters"));
        }
        if let [map, _, ..] = body
            && let Kind::Map(entries) = &map.kind
            && entries.iter().step_by(2).any(
                |key| matches!(&key.kind, Kind::Keyword(name) if name == ":pre" || name == ":post"),
            )
        {
            return Err(eval.error(
                map.span,
                "Parenox does not support function pre/post conditions",
            ));
        }

        let arity = if rest.is_some() {
            Arity::Variadic(required.len())
        } else {
            Arity::Fixed(required.len())
        };
        for method in previous {
            check_overload(arity, method.arity).map_err(|message| eval.error(span, message))?;
        }

        // Every clause has its own locals, but the closure shares captures across clauses.
        self.locals.clear();
        self.local_count = arity.slots();
        if let Some(name) = this {
            self.locals.push((name.to_owned(), Slot::This));
        }
        let mut patterns = Vec::new();
        for (index, param) in required.iter().chain(rest).enumerate() {
            let slot = Slot::Local(index);
            if let Some(name) = binding_name(param) {
                self.locals.push((name.to_owned(), slot));
            } else if parameters == Parameters::Destructure && matches!(param.kind, Kind::Vector(_))
            {
                let pattern = Pattern::parse(param, "fn parameter")
                    .map_err(|(span, error)| eval.error(span, error))?;
                patterns.push((slot, pattern, param.span));
            } else {
                return Err(eval.error(param.span, "Parenox requires simple symbol parameters"));
            }
        }
        // Raw arguments occupy the first slots on call and recur. Public fn
        // introduces destructured bindings after all simple parameter names,
        // just as its implicit let does on the JVM.
        let entry = self.code.len();
        for (slot, pattern, span) in patterns {
            self.emit(Op::Load(slot), span);
            self.bind_pattern(pattern, span);
        }
        self.recur_target = Some(RecurTarget {
            arity: arity.slots(),
            local_base: 0,
            entry,
        });
        self.body(body, true, span)?;
        self.emit(Op::Return, span);
        Ok(Method { arity, entry })
    }

    fn resolve(&mut self, symbol: &str, span: Span) -> Result<Option<Name>, RunError> {
        let (namespace, name) = symbol_location(symbol);
        if namespace.is_none()
            && let Some(slot) = self.lookup(name)
        {
            return Ok(Some(Name::Lexical(slot)));
        }
        let eval = self.cx.eval;
        let current = &eval.engine.namespace;
        let target = namespace
            .map(|name| eval.namespace_alias(current, name).unwrap_or(name))
            .unwrap_or(current);
        if eval.resolve_source_global(target, name, span)?.is_some()
            || (target == &**current && self.cx.var == Some(name))
        {
            return Ok(Some(Name::Global(target.into(), name.into())));
        }
        let Some(core) = eval.core_reference(symbol) else {
            return Ok(None);
        };
        if namespace.is_none() && eval.resolve_global("clojure.core", core).is_some() {
            return Ok(Some(Name::Global("clojure.core".into(), name.into())));
        }
        if eval.find_macro(symbol).is_some() {
            return Ok(None);
        }
        Ok(Builtin::named(core).map(Name::Builtin))
    }

    fn emit(&mut self, op: Op, span: Span) -> usize {
        let index = self.code.len();
        self.code.push(Instruction { op, span });
        index
    }

    fn patch_jump(&mut self, index: usize) {
        let next = self.code.len();
        match &mut self.code[index].op {
            Op::Jump(target) | Op::JumpIf { target, .. } => *target = next,
            _ => unreachable!("branch instruction"),
        }
    }

    fn bind(&mut self, name: &str) {
        let index = self.local_count;
        self.local_count += 1;
        self.locals.push((name.to_owned(), Slot::Local(index)));
    }

    fn body(&mut self, forms: &[Form], tail: bool, span: Span) -> Result<(), RunError> {
        let Some((last, prefix)) = forms.split_last() else {
            self.emit(Op::Constant(Value::Nil), span);
            return Ok(());
        };
        for form in prefix {
            self.expression(form, false)?;
            self.emit(Op::Pop, form.span);
        }
        self.expression(last, tail)
    }

    fn expressions(&mut self, forms: &[Form]) -> Result<(), RunError> {
        for form in forms {
            self.expression(form, false)?;
        }
        Ok(())
    }

    fn expression(&mut self, form: &Form, tail: bool) -> Result<(), RunError> {
        let eval = self.cx.eval;
        eval.deadline.check()?;
        let op = match &form.kind {
            Kind::Symbol(symbol) => self
                .resolve(symbol, form.span)?
                .filter(|name| !matches!(name, Name::Builtin(Builtin::MapEntry)))
                .map(Name::load)
                .or_else(|| {
                    java::literal(symbol)
                        .filter(|_| eval.find_macro(symbol).is_none())
                        .map(Op::Constant)
                })
                .ok_or_else(|| {
                    eval.error(form.span, format!("Unable to resolve symbol: {symbol}"))
                })?,
            Kind::Quote(quoted) => Op::Constant(eval.quoted(quoted)?),
            Kind::List(items) => return self.list(form.span, items, tail),
            Kind::Vector(items) => {
                self.expressions(items)?;
                Op::Vector(items.len())
            }
            Kind::Set(items) => {
                self.expressions(items)?;
                Op::Set(items.len())
            }
            Kind::Map(entries) => {
                let pairs = map_pairs(entries).map_err(|error| eval.error(form.span, error))?;
                for [key, value] in pairs {
                    self.expression(key, false)?;
                    self.expression(value, false)?;
                    self.emit(Op::CheckMapKey, key.span);
                }
                Op::Map(pairs.len())
            }
            _ => Op::Constant(eval.scalar(form)?),
        };
        self.emit(op, form.span);
        Ok(())
    }

    fn list(&mut self, span: Span, items: &[Form], tail: bool) -> Result<(), RunError> {
        let eval = self.cx.eval;
        let Some((head, args)) = items.split_first() else {
            self.emit(Op::Constant(Value::list(Vec::new()).unwrap()), span);
            return Ok(());
        };
        let mut name = None;
        if let Kind::Symbol(symbol) = &head.kind {
            match symbol.as_str() {
                "quote" => {
                    let [quoted] = args else {
                        return Err(eval.error(span, "quote requires one argument"));
                    };
                    self.emit(Op::Constant(eval.quoted(quoted)?), span);
                    return Ok(());
                }
                "if" => {
                    let [test, yes, fallback @ ..] = args else {
                        return Err(eval.error(span, "if requires two or three arguments"));
                    };
                    if fallback.len() > 1 {
                        return Err(eval.error(span, "if requires two or three arguments"));
                    }
                    return self.conditional(
                        test,
                        false,
                        std::slice::from_ref(yes),
                        fallback,
                        tail,
                        span,
                    );
                }
                "do" => return self.body(args, tail, span),
                "let*" => return self.bindings(args, span, tail, BindingForm::RawLet),
                "loop*" => return self.bindings(args, span, tail, BindingForm::Loop),
                "fn*" => return self.closure(args, head.span, Parameters::Symbols),
                "recur" => {
                    let target = self.recur_target.expect("compiled body has a recur target");
                    recur::check_arity(tail.then_some(target.arity), args.len())
                        .map_err(|message| eval.error(head.span, message))?;
                    self.expressions(args)?;
                    self.emit(Op::Recur(target), span);
                    return Ok(());
                }
                _ => {}
            }
            if let Some(template) = eval.find_macro(symbol).cloned()
                && (symbol_location(symbol).0.is_some() || self.lookup(symbol).is_none())
            {
                return self.expand(Rewrite::User(symbol, template), head.span, args, tail);
            }
            match self.resolve(symbol, head.span)? {
                Some(Name::Builtin(builtin)) if !builtin.requires_dispatch() => {
                    builtin
                        .check_inline_arity(args.len())
                        .map_err(|message| eval.error(span, message))?;
                    self.expressions(args)?;
                    let op = if builtin.uses_state() {
                        Op::StatefulBuiltin(builtin, args.len())
                    } else {
                        Op::Builtin(builtin, args.len())
                    };
                    self.emit(op, span);
                    return Ok(());
                }
                Some(target) => {
                    self.emit(target.load(), head.span);
                    name = Some(symbol.as_str().into());
                }
                None => match eval.core_reference(symbol) {
                    Some("fn") => return self.closure(args, head.span, Parameters::Destructure),
                    Some(core @ ("->" | "->>")) => {
                        return self.expand(Rewrite::Thread(core == "->"), head.span, args, tail);
                    }
                    Some("let") => return self.bindings(args, span, tail, BindingForm::Let),
                    Some("loop") => return self.bindings(args, span, tail, BindingForm::Loop),
                    Some("letfn") => return self.letfn(args, span, tail),
                    Some("vswap!") => {
                        return self.expand(Rewrite::SwapVolatile, head.span, args, false);
                    }
                    Some(core @ ("if-let" | "when-let")) => {
                        return self.conditional_let(core, args, span, tail);
                    }
                    Some("lazy-seq") => {
                        self.emit(Op::Constant(Value::Builtin(Builtin::LazySeq)), head.span);
                        self.closure(&deferred_body(args, span), span, Parameters::Symbols)?;
                        self.emit(
                            Op::Call {
                                count: 1,
                                name: Some("lazy-seq".into()),
                                head: head.span,
                            },
                            span,
                        );
                        return Ok(());
                    }
                    Some(core @ ("and" | "or")) => {
                        return self.short_circuit(args, core == "and", span, tail);
                    }
                    Some(core @ ("when" | "when-not")) => {
                        let Some((test, body)) = args.split_first() else {
                            return Err(eval.error(span, format!("{core} requires a test")));
                        };
                        return self.conditional(test, core == "when-not", body, &[], tail, span);
                    }
                    None if eval.core_excluded(symbol) => {
                        return Err(
                            eval.error(head.span, format!("Unable to resolve symbol: {symbol}"))
                        );
                    }
                    _ => {
                        return Err(eval.error(
                            head.span,
                            format!("Unsupported function or macro: {symbol}"),
                        ));
                    }
                },
            }
        } else {
            self.expression(head, false)?;
        };
        self.expressions(args)?;
        self.emit(
            Op::Call {
                count: args.len(),
                name,
                head: head.span,
            },
            span,
        );
        Ok(())
    }

    fn expand(
        &mut self,
        rewrite: Rewrite<'_>,
        span: Span,
        args: &[Form],
        tail: bool,
    ) -> Result<(), RunError> {
        let eval = self.cx.eval;
        let guard = eval
            .expansions
            .enter()
            .map_err(|error| eval.error(span, error))?;
        let form = rewrite
            .expand(&guard, args, span)
            .map_err(|(span, error)| eval.error(span, error))?;
        self.expression(&form, tail)
    }

    fn closure(
        &mut self,
        forms: &[Form],
        span: Span,
        parameters: Parameters,
    ) -> Result<(), RunError> {
        let prototype = self.cx.function(self, span, forms, None, parameters)?;
        self.emit(Op::Closure(prototype), span);
        Ok(())
    }

    fn letfn(&mut self, args: &[Form], span: Span, tail: bool) -> Result<(), RunError> {
        let LetFn { members, body } = LetFn::parse(args, span)
            .map_err(|(span, message)| self.cx.eval.error(span, message))?;
        if members.is_empty() {
            return self.body(body, tail, span);
        }
        // Peer references in member code are resolved by GroupScope, not by
        // these body locals (which do not exist at group construction time).
        let group = self.cx.group(self, &members)?;
        self.emit(Op::LetFn(group), span);
        let scope = self.locals.len();
        for member in &members {
            self.bind(member.name);
        }
        self.body(body, tail, span)?;
        self.locals.truncate(scope);
        self.local_count -= members.len();
        self.emit(Op::Leave(members.len()), span);
        Ok(())
    }

    fn bindings(
        &mut self,
        args: &[Form],
        span: Span,
        tail: bool,
        form: BindingForm,
    ) -> Result<(), RunError> {
        let eval = self.cx.eval;
        let kind = form.name();
        let looping = form == BindingForm::Loop;
        let Some((
            Form {
                kind: Kind::Vector(bindings),
                ..
            },
            body,
        )) = args.split_first()
        else {
            return Err(eval.error(span, format!("{kind} requires a binding vector")));
        };
        let (pairs, []) = bindings.as_chunks::<2>() else {
            return Err(eval.error(span, format!("{kind} requires a value for each binding")));
        };
        let scope = self.locals.len();
        let local_base = self.local_count;
        for [binding, value] in pairs {
            let pattern = form
                .pattern(binding)
                .map_err(|(span, message)| eval.error(span, message))?;
            self.expression(value, false)?;
            self.bind_pattern(pattern, binding.span);
        }
        let outer_target = self.recur_target;
        if looping {
            self.recur_target = Some(RecurTarget {
                arity: pairs.len(),
                local_base,
                entry: self.code.len(),
            });
        }
        self.body(body, looping || tail, span)?;
        self.recur_target = outer_target;
        self.locals.truncate(scope);
        let bound = self.local_count - local_base;
        self.local_count = local_base;
        if bound != 0 {
            self.emit(Op::Leave(bound), span);
        }
        Ok(())
    }

    fn conditional_let(
        &mut self,
        name: &str,
        args: &[Form],
        span: Span,
        tail: bool,
    ) -> Result<(), RunError> {
        let ConditionalLet {
            init,
            then,
            otherwise,
            pattern_span,
            pattern,
        } = ConditionalLet::parse(name, args, span)
            .map_err(|(span, message)| self.cx.eval.error(span, message))?;

        self.expression(init, false)?;
        self.emit(Op::Dup, init.span);
        let skip = self.emit(
            Op::JumpIf {
                test: false,
                target: 0,
            },
            init.span,
        );
        let scope = self.locals.len();
        let local_count = self.local_count;
        self.bind_pattern(pattern, pattern_span);
        let count = self.local_count - local_count;
        self.body(then, tail, span)?;
        self.locals.truncate(scope);
        self.local_count = local_count;
        if count != 0 {
            self.emit(Op::Leave(count), pattern_span);
        }

        let done = self.emit(Op::Jump(0), span);
        self.patch_jump(skip);
        self.emit(Op::Pop, init.span);
        self.body(otherwise, tail, span)?;
        self.patch_jump(done);
        Ok(())
    }

    fn bind_pattern(&mut self, pattern: Pattern<'_>, span: Span) {
        for name in pattern.names() {
            self.bind(name);
        }
        let op = match pattern.shape() {
            Shape::Symbol => Op::Bind,
            shape @ Shape::Vector { .. } => Op::Unpack(shape),
        };
        self.emit(op, span);
    }

    fn conditional(
        &mut self,
        condition: &Form,
        skip_if: bool,
        yes: &[Form],
        no: &[Form],
        tail: bool,
        span: Span,
    ) -> Result<(), RunError> {
        self.expression(condition, false)?;
        let skip = self.emit(
            Op::JumpIf {
                test: skip_if,
                target: 0,
            },
            condition.span,
        );
        self.body(yes, tail, span)?;
        let done = self.emit(Op::Jump(0), span);
        self.patch_jump(skip);
        self.body(no, tail, span)?;
        self.patch_jump(done);
        Ok(())
    }

    fn short_circuit(
        &mut self,
        forms: &[Form],
        and: bool,
        span: Span,
        tail: bool,
    ) -> Result<(), RunError> {
        let Some((last, prefix)) = forms.split_last() else {
            self.emit(
                Op::Constant(if and { Value::Bool(true) } else { Value::Nil }),
                span,
            );
            return Ok(());
        };
        let mut jumps = Vec::new();
        for form in prefix {
            self.expression(form, false)?;
            self.emit(Op::Dup, form.span);
            jumps.push(self.emit(
                Op::JumpIf {
                    test: !and,
                    target: 0,
                },
                form.span,
            ));
            self.emit(Op::Pop, form.span);
        }
        self.expression(last, tail)?;
        for jump in jumps {
            self.patch_jump(jump);
        }
        Ok(())
    }
}
