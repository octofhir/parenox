//! The Parenox evaluator for the portable Clojure forms it implements.
mod core;
mod equality;
mod long_loop;
mod lookup;
mod recur;
mod update;
mod value;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parenox_frontend::reader::{
    Conditionals, Form, IntegerLiteralClass, Kind, NumericLiteral, Span,
    classify_number_with_class, read_prefix,
};

use crate::{Phase, RunError};
use core::Builtin;
use value::{MAX_MAP_ENTRIES, Value};

type Namespace = BTreeMap<String, Value>;

/// A single evaluator session with its own namespace and var roots.
pub struct Engine {
    namespaces: BTreeMap<Arc<str>, Namespace>,
    namespace: Arc<str>,
}

impl Default for Engine {
    fn default() -> Self {
        let namespace: Arc<str> = "user".into();
        Self {
            namespaces: BTreeMap::from([(namespace.clone(), Namespace::new())]),
            namespace,
        }
    }
}

impl Engine {
    /// Evaluate each input in sequence and return the last readable value.
    pub fn eval(
        &mut self,
        expressions: &[String],
        output: &mut dyn Write,
        timeout: Option<Duration>,
    ) -> Result<String, RunError> {
        let deadline = Deadline::new(timeout, "eval");
        let mut result = Value::Nil;
        for (index, source) in expressions.iter().enumerate() {
            let path = format!("<expr:{}>", index + 1);
            if let Some(value) =
                self.eval_source(source, &path, Conditionals::Reject, None, output, deadline)?
            {
                result = value;
            }
        }
        deadline.check()?;
        Ok(result.to_string())
    }

    /// Execute a portable file without a subprocess or an automatic JVM fallback.
    pub fn run_script(
        &mut self,
        project: &Path,
        script: &Path,
        args: &[OsString],
        output: &mut dyn Write,
        timeout: Option<Duration>,
    ) -> Result<(), RunError> {
        let deadline = Deadline::new(timeout, "run");
        let conditionals = match script.extension().and_then(|ext| ext.to_str()) {
            Some("clj") => Conditionals::Reject,
            Some("cljc") => Conditionals::Select(":clj"),
            _ => {
                return Err(RunError::new(
                    Phase::Selection,
                    "--backend parenox run expects a .clj or .cljc file",
                ));
            }
        };
        let path = super::project::project_root(project)?.join(script);
        if !path.is_file() {
            return Err(RunError::new(
                Phase::Selection,
                format!("{}: expected a script file", path.display()),
            ));
        }
        let path_text = path
            .to_str()
            .ok_or_else(|| RunError::new(Phase::Selection, "Script path must be UTF-8"))?;
        let arguments = args
            .iter()
            .map(|arg| {
                arg.to_str()
                    .map(|text| Value::String(text.into()))
                    .ok_or_else(|| {
                        RunError::new(Phase::Selection, "Script arguments must be UTF-8")
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let bindings = ScriptBindings {
            file: Value::String(path_text.into()),
            arguments: if arguments.is_empty() {
                Value::Nil
            } else {
                Value::list(arguments).unwrap()
            },
        };
        let source = fs::read_to_string(&path).map_err(|error| {
            RunError::new(Phase::Load, error.to_string())
                .at_file(path_text.into(), None)
                .with_exit_code(1)
        })?;
        self.eval_source(
            &source,
            path_text,
            conditionals,
            Some(&bindings),
            output,
            deadline,
        )
        .map(|_| ())
        .map_err(|error| {
            if error.exit_code().is_some() {
                error
            } else {
                error.with_exit_code(1)
            }
        })
    }

    fn eval_source(
        &mut self,
        source: &str,
        path: &str,
        conditionals: Conditionals<'_>,
        script: Option<&ScriptBindings>,
        output: &mut dyn Write,
        deadline: Deadline,
    ) -> Result<Option<Value>, RunError> {
        deadline.check()?;
        let (forms, error) = read_prefix(source, conditionals);
        let mut eval = Evaluation {
            reader_namespace: self.namespace.clone(),
            engine: self,
            source,
            path,
            output,
            locals: Vec::new(),
            deadline,
            script,
        };
        let mut result = None;
        for form in &forms {
            // Read auto-resolved keywords in the namespace at the start
            // of each top-level form.
            eval.reader_namespace = eval.engine.namespace.clone();
            result = Some(eval.form(form, true)?);
        }
        if let Some(error) = error {
            return Err(RunError::new(Phase::Execution, error.message)
                .at_file(path.to_owned(), Some(error.span)));
        }
        deadline.check()?;
        Ok(result)
    }
}

#[derive(Clone, Copy)]
struct Deadline {
    budget: Option<(Instant, Duration)>,
    operation: &'static str,
}

impl Deadline {
    fn new(timeout: Option<Duration>, operation: &'static str) -> Self {
        Self {
            budget: timeout.map(|timeout| (Instant::now(), timeout)),
            operation,
        }
    }

    fn check(self) -> Result<(), RunError> {
        if let Some((started, timeout)) = self.budget
            && started.elapsed() >= timeout
        {
            return Err(RunError::new(
                Phase::Execution,
                format!(
                    "Clojure {} timed out after {} ms",
                    self.operation,
                    timeout.as_millis()
                ),
            )
            .with_exit_code(124));
        }
        Ok(())
    }
}

struct ScriptBindings {
    file: Value,
    arguments: Value,
}

impl ScriptBindings {
    fn resolve(&self, name: &str) -> Option<&Value> {
        match name {
            "*file*" => Some(&self.file),
            "*command-line-args*" => Some(&self.arguments),
            _ => None,
        }
    }
}

struct Evaluation<'a, 'session, 'log> {
    engine: &'session mut Engine,
    source: &'a str,
    reader_namespace: Arc<str>,
    path: &'a str,
    output: &'log mut dyn Write,
    locals: Vec<(&'a str, Value)>,
    deadline: Deadline,
    script: Option<&'session ScriptBindings>,
}

enum Outcome {
    Value(Value),
    Recur(Vec<Value>),
}

impl<'a> Evaluation<'a, '_, '_> {
    fn form(&mut self, form: &'a Form, top_level: bool) -> Result<Value, RunError> {
        match self.evaluate(form, top_level, None)? {
            Outcome::Value(value) => Ok(value),
            Outcome::Recur(_) => unreachable!("ordinary expressions cannot return a recur"),
        }
    }

    fn evaluate(
        &mut self,
        form: &'a Form,
        top_level: bool,
        recur_arity: Option<usize>,
    ) -> Result<Outcome, RunError> {
        self.deadline.check()?;
        let value = match &form.kind {
            Kind::Symbol(name) => self
                .resolve(name)
                .cloned()
                .ok_or_else(|| self.error(form.span, format!("Unable to resolve symbol: {name}"))),
            Kind::Quote(quoted) => self.quoted(quoted),
            Kind::List(items) => return self.call(form, items, top_level, recur_arity),
            Kind::Vector(items) => {
                let items = self.values(items)?;
                self.collection(form.span, Value::vector(items))
            }
            Kind::Map(entries) => self.map(form.span, entries, false),
            _ => self.scalar(form),
        }?;
        Ok(Outcome::Value(value))
    }

    fn scalar(&self, form: &Form) -> Result<Value, RunError> {
        Ok(match &form.kind {
            Kind::Nil => Value::Nil,
            Kind::Bool(value) => Value::Bool(*value),
            Kind::Number => {
                let token = &self.source[form.span.start.offset..form.span.end.offset];
                match classify_number_with_class(token) {
                    (NumericLiteral::Integer(value), Some(IntegerLiteralClass::Long)) => {
                        Value::Integer(value)
                    }
                    _ => return Err(self.error(form.span, "Parenox supports Long literals here")),
                }
            }
            Kind::String(value) => Value::String(value.as_str().into()),
            Kind::Keyword(value) => {
                if let Some(name) = value.strip_prefix("::") {
                    if name.contains('/') {
                        return Err(
                            self.error(form.span, "Parenox does not support keyword aliases")
                        );
                    }
                    Value::keyword_parts(Some(&self.reader_namespace), name)
                } else {
                    Value::keyword(value.strip_prefix(':').unwrap_or(value))
                }
            }
            Kind::Utf16String(_) => {
                return Err(self.error(
                    form.span,
                    "Parenox does not support unpaired UTF-16 surrogates",
                ));
            }
            _ => return Err(self.error(form.span, "Unsupported form in the Parenox evaluator")),
        })
    }

    fn quoted(&mut self, form: &'a Form) -> Result<Value, RunError> {
        self.deadline.check()?;
        match &form.kind {
            Kind::Symbol(name) => Ok(Value::Symbol(name.as_str().into())),
            Kind::Quote(quoted) => {
                let quoted = self.quoted(quoted)?;
                self.collection(
                    form.span,
                    Value::list(vec![Value::Symbol("quote".into()), quoted]),
                )
            }
            Kind::List(items) | Kind::Vector(items) => {
                let values = items
                    .iter()
                    .map(|item| self.quoted(item))
                    .collect::<Result<Vec<_>, _>>()?;
                let collection = if matches!(form.kind, Kind::List(_)) {
                    Value::list(values)
                } else {
                    Value::vector(values)
                };
                self.collection(form.span, collection)
            }
            Kind::Map(entries) => self.map(form.span, entries, true),
            _ => self.scalar(form),
        }
    }

    fn map(&mut self, span: Span, entries: &'a [Form], quoted: bool) -> Result<Value, RunError> {
        let (pairs, []) = entries.as_chunks::<2>() else {
            return Err(self.error(span, "Map literal requires key/value pairs"));
        };
        if pairs.len() > MAX_MAP_ENTRIES {
            return Err(self.error(
                span,
                format!("Parenox supports up to {MAX_MAP_ENTRIES} entries in a map literal"),
            ));
        }
        let mut result = Vec::with_capacity(pairs.len());
        for [key, value] in pairs {
            let (key_value, value) = if quoted {
                (self.quoted(key)?, self.quoted(value)?)
            } else {
                (self.form(key, false)?, self.form(value, false)?)
            };
            if !key_value.is_scalar_map_key() {
                return Err(self.error(key.span, "Parenox supports scalar map keys"));
            }
            result.push((key_value, value));
        }
        for (index, (key, _)) in result.iter().enumerate() {
            if result[..index].iter().any(|(prior, _)| prior == key) {
                let printed = if *key == Value::Nil {
                    "null".to_owned()
                } else {
                    key.display(false).to_string()
                };
                return Err(self.error(span, format!("Duplicate key: {printed}")));
            }
        }
        self.collection(span, Value::map(result))
    }

    fn collection(&self, span: Span, value: Option<Value>) -> Result<Value, RunError> {
        value.ok_or_else(|| self.error(span, "Parenox value nesting limit exceeded"))
    }

    fn resolve(&self, name: &str) -> Option<&Value> {
        if let Some((namespace, local)) = name.split_once('/') {
            if namespace == "clojure.core" {
                return self.script?.resolve(local);
            }
            return self.engine.namespaces.get(namespace)?.get(local);
        }
        self.locals
            .iter()
            .rev()
            .find_map(|(local, value)| (*local == name).then_some(value))
            .or_else(|| {
                self.engine
                    .namespaces
                    .get(&self.engine.namespace)?
                    .get(name)
            })
            .or_else(|| self.script?.resolve(name))
    }

    fn core_name(&self, symbol: &'a str) -> Option<&'a str> {
        if let Some((namespace, name)) = symbol.split_once('/') {
            return (namespace == "clojure.core").then_some(name);
        }
        self.resolve(symbol).is_none().then_some(symbol)
    }

    fn call(
        &mut self,
        form: &'a Form,
        items: &'a [Form],
        top_level: bool,
        recur_arity: Option<usize>,
    ) -> Result<Outcome, RunError> {
        let Some((head, args)) = items.split_first() else {
            return self
                .collection(form.span, Value::list(Vec::new()))
                .map(Outcome::Value);
        };
        let Kind::Symbol(symbol) = &head.kind else {
            return Err(self.error(head.span, "Parenox requires a named call target here"));
        };
        match symbol.as_str() {
            "quote" => {
                let [quoted] = args else {
                    return Err(self.error(form.span, "quote requires one argument"));
                };
                return self.quoted(quoted).map(Outcome::Value);
            }
            "if" => {
                let [test, consequent, fallback @ ..] = args else {
                    return Err(self.error(form.span, "if requires two or three arguments"));
                };
                if fallback.len() > 1 {
                    return Err(self.error(form.span, "if requires two or three arguments"));
                }
                let selected = if self.form(test, false)?.truthy() {
                    Some(consequent)
                } else {
                    fallback.first()
                };
                return selected.map_or(Ok(Outcome::Value(Value::Nil)), |form| {
                    self.evaluate(form, false, recur_arity)
                });
            }
            "do" => return self.body(args, top_level, recur_arity),
            "let*" => return self.binding_form(form.span, args, recur_arity, false),
            "loop*" => return self.binding_form(form.span, args, None, true),
            "recur" => {
                recur::check_arity(recur_arity, args.len())
                    .map_err(|error| self.error(head.span, error))?;
                return self.values(args).map(Outcome::Recur);
            }
            "def" if top_level => return self.define(form.span, args).map(Outcome::Value),
            _ => {}
        }
        let Some(core) = self.core_name(symbol) else {
            return Err(self.error(head.span, format!("Parenox cannot call {symbol} here")));
        };
        match core {
            "let" => self.binding_form(form.span, args, recur_arity, false),
            "loop" => self.binding_form(form.span, args, None, true),
            "and" | "or" => self.short_circuit(args, core == "and", recur_arity),
            "when" | "when-not" => {
                let Some((test, body)) = args.split_first() else {
                    return Err(self.error(form.span, format!("{core} requires a test")));
                };
                if self.form(test, false)?.truthy() == (core == "when") {
                    self.body(body, false, recur_arity)
                } else {
                    Ok(Outcome::Value(Value::Nil))
                }
            }
            "ns" if top_level => self.change_namespace(form.span, args).map(Outcome::Value),
            _ => {
                let builtin = Builtin::named(core).ok_or_else(|| {
                    self.error(
                        head.span,
                        format!("Unsupported function or macro: {symbol}"),
                    )
                })?;
                builtin
                    .check_inline_arity(args.len())
                    .map_err(|message| self.error(form.span, message))?;
                // In tight loops the common unary and binary calls do not
                // need an argument-vector allocation.
                let result = match args {
                    [] => builtin.apply(&[], self.output),
                    [a] => {
                        let a = self.form(a, false)?;
                        builtin.apply(&[a], self.output)
                    }
                    [a, b] => {
                        let a = self.form(a, false)?;
                        let b = self.form(b, false)?;
                        builtin.apply(&[a, b], self.output)
                    }
                    _ => {
                        let values = self.values(args)?;
                        builtin.apply(&values, self.output)
                    }
                };
                result
                    .map(Outcome::Value)
                    .map_err(|message| self.error(form.span, message))
            }
        }
    }

    fn values(&mut self, forms: &'a [Form]) -> Result<Vec<Value>, RunError> {
        forms.iter().map(|form| self.form(form, false)).collect()
    }

    fn short_circuit(
        &mut self,
        forms: &'a [Form],
        and: bool,
        recur_arity: Option<usize>,
    ) -> Result<Outcome, RunError> {
        let Some((last, prefix)) = forms.split_last() else {
            return Ok(Outcome::Value(if and {
                Value::Bool(true)
            } else {
                Value::Nil
            }));
        };
        for form in prefix {
            let value = self.form(form, false)?;
            if value.truthy() != and {
                return Ok(Outcome::Value(value));
            }
        }
        self.evaluate(last, false, recur_arity)
    }

    fn body(
        &mut self,
        forms: &'a [Form],
        top_level: bool,
        recur_arity: Option<usize>,
    ) -> Result<Outcome, RunError> {
        let Some((last, prefix)) = forms.split_last() else {
            return Ok(Outcome::Value(Value::Nil));
        };
        for form in prefix {
            self.form(form, top_level)?;
        }
        self.evaluate(last, top_level, recur_arity)
    }

    fn binding_form(
        &mut self,
        span: Span,
        args: &'a [Form],
        recur_arity: Option<usize>,
        looping: bool,
    ) -> Result<Outcome, RunError> {
        let name = if looping { "loop" } else { "let" };
        let Some((bindings, body)) = args.split_first() else {
            return Err(self.error(span, format!("{name} requires a binding vector")));
        };
        let Kind::Vector(bindings) = &bindings.kind else {
            return Err(self.error(bindings.span, format!("{name} requires a binding vector")));
        };
        let (pairs, []) = bindings.as_chunks::<2>() else {
            return Err(self.error(span, format!("{name} requires a value for each binding")));
        };
        if let Some([name, _]) = pairs.iter().find(|[name, _]| binding_name(name).is_none()) {
            return Err(self.error(name.span, "Parenox requires simple symbol bindings"));
        }
        if looping {
            // Validate even a dead branch in the compiled loop body before
            // evaluating any initializer.
            recur::validate_loop(pairs, body, |name| self.core_name(name).is_some())
                .map_err(|(span, error)| self.error(span, error))?;
        }
        let scope = self.locals.len();
        let result = (|| {
            for [name, value] in pairs {
                let value = self.form(value, false)?;
                self.locals.push((binding_name(name).unwrap(), value));
            }
            if !looping {
                return self.body(body, false, recur_arity);
            }
            if let Some(compiled) = long_loop::compile(self, scope, body) {
                return compiled.run(self).map(Outcome::Value);
            }
            loop {
                match self.body(body, false, Some(pairs.len()))? {
                    Outcome::Value(value) => return Ok(Outcome::Value(value)),
                    Outcome::Recur(values) => {
                        // All replacement expressions were evaluated in the
                        // old environment before any local is overwritten.
                        for ((_, slot), value) in self.locals[scope..].iter_mut().zip(values) {
                            *slot = value;
                        }
                    }
                }
            }
        })();
        self.locals.truncate(scope);
        result
    }

    fn change_namespace(&mut self, span: Span, args: &[Form]) -> Result<Value, RunError> {
        let [form] = args else {
            return Err(self.error(span, "Parenox supports ns with a name and no clauses"));
        };
        let Kind::Symbol(name) = &form.kind else {
            return Err(self.error(form.span, "ns requires a namespace symbol"));
        };
        if name.contains(['/', ':']) || name == "clojure.core" {
            return Err(self.error(form.span, "Parenox requires a user namespace"));
        }
        let namespace: Arc<str> = name.as_str().into();
        self.engine.namespaces.entry(namespace.clone()).or_default();
        self.engine.namespace = namespace;
        Ok(Value::Nil)
    }

    fn define(&mut self, span: Span, args: &'a [Form]) -> Result<Value, RunError> {
        let [name, value] = args else {
            return Err(self.error(span, "Parenox requires a name and initializer for def"));
        };
        let name = binding_name(name)
            .ok_or_else(|| self.error(name.span, "def requires a simple symbol"))?;
        let value = self.form(value, false)?;
        let namespace = self.engine.namespace.clone();
        self.engine
            .namespaces
            .get_mut(&namespace)
            .unwrap()
            .insert(name.into(), value);
        Ok(Value::Var {
            namespace,
            name: name.into(),
        })
    }

    fn error(&self, span: Span, message: impl Into<String>) -> RunError {
        RunError::new(Phase::Execution, message).at_file(self.path.to_owned(), Some(span))
    }
}

fn binding_name(form: &Form) -> Option<&str> {
    let Kind::Symbol(name) = &form.kind else {
        return None;
    };
    (!name.contains('/') && name != "&").then_some(name)
}
