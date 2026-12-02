//! The Parenox evaluator for the portable Clojure forms it implements.
mod anonymous;
mod bindings;
mod collection_ops;
mod comparison;
mod concat;
mod core;
mod equality;
mod java;
mod lazy;
mod loader;
mod long_loop;
mod lookup;
mod macros;
mod queue;
mod recur;
mod sequence;
mod sets;
mod threading;
mod transients;
mod update;
mod value;
mod vm;
mod volatiles;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use parenox_frontend::reader::{
    Conditionals, Form, IntegerLiteralClass, Kind, NumericLiteral, Span,
    classify_number_with_class, read_prefix,
};

use crate::{Phase, RunError};
use core::Builtin;
use loader::Loader;
use macros::{Expansion, Rewrite, TemplateMacro};
use value::{MAX_MAP_ENTRIES, Value};

const STDIN_PATH: &str = "<stdin>";
const MAX_STDIN_BYTES: usize = 4 * 1024 * 1024;

struct ScriptInput {
    project: PathBuf,
    file: String,
    conditionals: Conditionals<'static>,
}

impl ScriptInput {
    fn inspect(project: &Path, script: &Path) -> Result<Self, RunError> {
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
        let project = super::project::project_root(project)?;
        let path = project.join(script);
        if !path.is_file() {
            return Err(RunError::new(
                Phase::Selection,
                format!("{}: expected a script file", path.display()),
            ));
        }
        let file = path
            .into_os_string()
            .into_string()
            .map_err(|_| RunError::new(Phase::Selection, "Script path must be UTF-8"))?;
        Ok(Self {
            project,
            file,
            conditionals,
        })
    }
}

#[derive(Default)]
struct Namespace {
    vars: BTreeMap<String, VarRoot>,
    macros: BTreeMap<String, Arc<TemplateMacro>>,
    aliases: BTreeMap<String, Arc<str>>,
    core_exclusions: BTreeSet<String>,
}

struct VarRoot {
    value: Value,
    visibility: Visibility,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Visibility {
    Public,
    Private,
}

/// A single evaluator session with its own namespace and var roots.
pub struct Engine {
    namespaces: BTreeMap<Arc<str>, Namespace>,
    namespace: Arc<str>,
    transients: transients::Transients,
    volatiles: volatiles::Volatiles,
    lazy_maps: lazy::LazyMaps,
    lazy_seqs: lazy::LazySeqs,
}

impl Default for Engine {
    fn default() -> Self {
        let namespace: Arc<str> = "user".into();
        Self {
            namespaces: BTreeMap::from([(namespace.clone(), Namespace::default())]),
            namespace,
            transients: transients::Transients::default(),
            volatiles: volatiles::Volatiles::default(),
            lazy_maps: lazy::LazyMaps::default(),
            lazy_seqs: lazy::LazySeqs::default(),
        }
    }
}

impl Engine {
    /// Validate an explicit script selection before preparing its dependencies.
    /// This does not read or execute source.
    pub fn validate_script(project: &Path, script: &Path) -> Result<(), RunError> {
        ScriptInput::inspect(project, script).map(|_| ())
    }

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
        result
            .check_printable()
            .map_err(|error| RunError::new(Phase::Execution, error))?;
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
        self.run_script_with_source_paths(project, &[], script, args, output, timeout)
    }

    /// Run a script and resolve local namespaces from the supplied directories and source JARs.
    /// Relative roots resolve from the project directory.
    pub fn run_script_with_source_paths(
        &mut self,
        project: &Path,
        source_paths: &[PathBuf],
        script: &Path,
        args: &[OsString],
        output: &mut dyn Write,
        timeout: Option<Duration>,
    ) -> Result<(), RunError> {
        let deadline = Deadline::new(timeout, "run");
        let ScriptInput {
            project,
            file,
            conditionals,
        } = ScriptInput::inspect(project, script)?;
        let mut loader = Loader::open(&project, source_paths)?;
        let bindings = ScriptBindings {
            file: Value::String(file.as_str().into()),
            arguments: argument_list(read_arguments(args)?),
        };
        let source = fs::read_to_string(&file).map_err(|error| {
            RunError::new(Phase::Load, error.to_string())
                .at_file(file.clone(), None)
                .with_exit_code(1)
        })?;
        self.eval_source(
            &source,
            &file,
            conditionals,
            Some(ScriptContext {
                bindings: &bindings,
                loader: &mut loader,
                expected_namespace: None,
            }),
            output,
            deadline,
        )
        .map(|_| ())
        .map_err(run_exit)
    }

    /// Read one UTF-8 Clojure script from stdin to EOF, then execute it.
    /// The timeout cannot interrupt a blocking read.
    pub fn run_stdin_with_source_paths(
        &mut self,
        project: &Path,
        source_paths: &[PathBuf],
        input: &mut dyn Read,
        args: &[OsString],
        output: &mut dyn Write,
        timeout: Option<Duration>,
    ) -> Result<(), RunError> {
        let deadline = Deadline::new(timeout, "run");
        let project = super::project::project_root(project)?;
        let mut loader = Loader::open(&project, source_paths)?;
        let bindings = ScriptBindings {
            file: Value::Nil,
            arguments: argument_list(read_arguments(args)?),
        };
        let source = read_stdin_source(input)?;
        self.eval_source(
            &source,
            STDIN_PATH,
            Conditionals::Reject,
            Some(ScriptContext {
                bindings: &bindings,
                loader: &mut loader,
                expected_namespace: None,
            }),
            output,
            deadline,
        )
        .map(|_| ())
        .map_err(run_exit)
    }

    /// Load a namespace from directories or source JARs and call its `-main`.
    /// Relative roots resolve from the project directory.
    pub fn run_main_with_source_paths(
        &mut self,
        project: &Path,
        source_paths: &[PathBuf],
        namespace: &str,
        args: &[OsString],
        output: &mut dyn Write,
        timeout: Option<Duration>,
    ) -> Result<(), RunError> {
        let deadline = Deadline::new(timeout, "run");
        if !crate::valid_native_namespace(namespace) {
            return Err(RunError::new(
                Phase::Selection,
                format!("Expected a local Clojure namespace for --main, got {namespace:?}"),
            ));
        }
        let project = super::project::project_root(project)?;
        let mut loader = Loader::open(&project, source_paths)?;
        let args = read_arguments(args)?;
        let bindings = ScriptBindings {
            file: Value::String("NO_SOURCE_PATH".into()),
            arguments: argument_list(args.clone()),
        };
        let path = loader
            .load(self, namespace, None, &bindings.arguments, output, deadline)
            .map_err(run_exit)?;
        let Some(Value::Closure(closure)) = self.resolve_global(namespace, "-main", None) else {
            return Err(RunError::new(
                Phase::Execution,
                format!("Namespace {namespace} needs a -main function"),
            )
            .at_file(path, None)
            .with_exit_code(1));
        };
        let closure = closure.clone();
        vm::call_main(self, &bindings, output, deadline, closure, args).map_err(run_exit)
    }

    // Compiled loads and the entry point do not introduce new source
    // references, so neither rechecks a Var's visibility.
    fn resolve_global<'a>(
        &'a self,
        namespace: &str,
        name: &str,
        bindings: Option<&'a ScriptBindings>,
    ) -> Option<&'a Value> {
        if namespace == "clojure.core" {
            // Dynamic run bindings are owned by the caller, not by Engine.
            return bindings?.resolve(name);
        }
        Some(&self.var_root(namespace, name)?.value)
    }

    fn var_root(&self, namespace: &str, name: &str) -> Option<&VarRoot> {
        self.namespaces.get(namespace)?.vars.get(name)
    }

    fn eval_source(
        &mut self,
        source: &str,
        path: &str,
        conditionals: Conditionals<'_>,
        script: Option<ScriptContext<'_>>,
        output: &mut dyn Write,
        deadline: Deadline,
    ) -> Result<Option<Value>, RunError> {
        deadline.check()?;
        let (forms, error) = read_prefix(source, conditionals);
        if let Some(expected) = script.as_ref().and_then(|script| script.expected_namespace) {
            match forms.first() {
                Some(first) => {
                    if let Some(declared) = loader::declaration_name(first) {
                        if declared != expected {
                            return Err(RunError::new(
                                Phase::Load,
                                format!("Expected namespace {expected}, found {declared}"),
                            )
                            .at_file(path.into(), Some(first.span)));
                        }
                    } else {
                        return Err(RunError::new(
                            Phase::Load,
                            format!("Namespace file must begin with (ns {expected} ...)"),
                        )
                        .at_file(path.into(), Some(first.span)));
                    }
                }
                None if error.is_none() => {
                    return Err(RunError::new(
                        Phase::Load,
                        format!("Namespace file must begin with (ns {expected} ...)"),
                    )
                    .at_file(path.into(), None));
                }
                // Preserve the reader error below.
                None => {}
            }
        }
        let mut eval = Evaluation {
            reader_namespace: self.namespace.clone(),
            engine: self,
            source,
            path,
            output,
            locals: Vec::new(),
            deadline,
            script,
            entered_namespace: false,
            expansions: Rc::new(Expansion::default()),
        };
        let mut result = None;
        let has_shorthand = source.contains("#(");
        for mut form in forms {
            if has_shorthand {
                anonymous::rewrite(&mut form).map_err(|(span, error)| eval.error(span, error))?;
            }
            // Read auto-resolved keywords in the namespace at the start
            // of each top-level form.
            eval.reader_namespace = eval.engine.namespace.clone();
            result = Some(eval.form(&form, true)?);
        }
        if let Some(error) = error {
            return Err(RunError::new(Phase::Execution, error.message)
                .at_file(path.to_owned(), Some(error.span)));
        }
        deadline.check()?;
        Ok(result)
    }
}

fn read_stdin_source(input: &mut dyn Read) -> Result<String, RunError> {
    let error = |message| {
        RunError::new(Phase::Load, message)
            .at_file(STDIN_PATH.into(), None)
            .with_exit_code(1)
    };
    let mut bytes = Vec::new();
    input
        .take((MAX_STDIN_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|why| error(format!("Cannot read stdin: {why}")))?;
    if bytes.len() > MAX_STDIN_BYTES {
        return Err(error("stdin source exceeds the 4 MiB limit".into()));
    }
    String::from_utf8(bytes)
        .map_err(|why| error(format!("stdin source must be UTF-8: {}", why.utf8_error())))
}

fn read_arguments(args: &[OsString]) -> Result<Vec<Value>, RunError> {
    args.iter()
        .map(|arg| {
            arg.to_str()
                .map(|text| Value::String(text.into()))
                .ok_or_else(|| RunError::new(Phase::Selection, "Run arguments must be UTF-8"))
        })
        .collect()
}

fn argument_list(args: Vec<Value>) -> Value {
    if args.is_empty() {
        Value::Nil
    } else {
        Value::list(args).expect("a flat list of strings")
    }
}

fn run_exit(error: RunError) -> RunError {
    if error.exit_code().is_some() {
        error
    } else {
        error.with_exit_code(1)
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

struct ScriptContext<'a> {
    bindings: &'a ScriptBindings,
    loader: &'a mut Loader,
    expected_namespace: Option<&'a str>,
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
    locals: Vec<(String, Value)>,
    deadline: Deadline,
    script: Option<ScriptContext<'session>>,
    entered_namespace: bool,
    expansions: Rc<Expansion>,
}

enum Outcome {
    Value(Value),
    Recur(Vec<Value>),
}

impl Evaluation<'_, '_, '_> {
    fn form(&mut self, form: &Form, top_level: bool) -> Result<Value, RunError> {
        match self.evaluate(form, top_level, None)? {
            Outcome::Value(value) => Ok(value),
            Outcome::Recur(_) => unreachable!("ordinary expressions cannot return a recur"),
        }
    }

    fn evaluate(
        &mut self,
        form: &Form,
        top_level: bool,
        recur_arity: Option<usize>,
    ) -> Result<Outcome, RunError> {
        self.deadline.check()?;
        let value = match &form.kind {
            Kind::Symbol(name) => self.symbol_value(name, form.span),
            Kind::Quote(quoted) => self.quoted(quoted),
            Kind::List(items) => return self.call(form, items, top_level, recur_arity),
            Kind::Vector(items) => {
                let items = self.values(items)?;
                self.collection(form.span, Value::vector(items))
            }
            Kind::Map(entries) => self.map(form.span, entries),
            Kind::Set(items) => {
                let items = self.values(items)?;
                sets::Set::literal(items).map_err(|error| self.error(form.span, error))
            }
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
                    if let Some((alias, name)) = name.split_once('/') {
                        let namespace = self
                            .namespace_alias(&self.reader_namespace, alias)
                            .ok_or_else(|| {
                                self.error(form.span, format!("Unknown keyword alias: {alias}"))
                            })?;
                        Value::keyword_parts(Some(namespace), name)
                    } else {
                        Value::keyword_parts(Some(&self.reader_namespace), name)
                    }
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

    fn quoted(&self, form: &Form) -> Result<Value, RunError> {
        self.deadline.check()?;
        match &form.kind {
            Kind::Symbol(name) => Ok(Value::Symbol(anonymous::printed_symbol(name).into())),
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
            Kind::Set(items) => {
                let values = items
                    .iter()
                    .map(|item| self.quoted(item))
                    .collect::<Result<Vec<_>, _>>()?;
                sets::Set::literal(values).map_err(|error| self.error(form.span, error))
            }
            Kind::Map(entries) => {
                let mut result = Vec::new();
                for [key, value] in
                    map_pairs(entries).map_err(|error| self.error(form.span, error))?
                {
                    let key_value = self.quoted(key)?;
                    let value = self.quoted(value)?;
                    check_map_key(&key_value).map_err(|error| self.error(key.span, error))?;
                    result.push((key_value, value));
                }
                finish_map(result).map_err(|error| self.error(form.span, error))
            }
            _ => self.scalar(form),
        }
    }

    fn map(&mut self, span: Span, entries: &[Form]) -> Result<Value, RunError> {
        let pairs = map_pairs(entries).map_err(|error| self.error(span, error))?;
        let mut result = Vec::with_capacity(pairs.len());
        for [key, value] in pairs {
            let key_value = self.form(key, false)?;
            let value = self.form(value, false)?;
            check_map_key(&key_value).map_err(|error| self.error(key.span, error))?;
            result.push((key_value, value));
        }
        finish_map(result).map_err(|error| self.error(span, error))
    }

    fn collection(&self, span: Span, value: Option<Value>) -> Result<Value, RunError> {
        value.ok_or_else(|| self.error(span, "Parenox value nesting limit exceeded"))
    }

    fn resolve(&self, name: &str) -> Option<&Value> {
        match symbol_location(name) {
            (Some(namespace), local) => {
                self.resolve_global(self.symbol_namespace(namespace), local)
            }
            (None, local) => self.resolve_unqualified(local),
        }
    }

    fn resolve_unqualified(&self, local: &str) -> Option<&Value> {
        if let Some((_, value)) = self.locals.iter().rev().find(|(name, _)| name == local) {
            return Some(value);
        }
        self.resolve_global(&self.engine.namespace, local)
            .or_else(|| {
                if self.core_excluded(local) {
                    return None;
                }
                self.script.as_ref()?.bindings.resolve(local)
            })
    }

    fn resolve_source_global(
        &self,
        namespace: &str,
        name: &str,
        span: Span,
    ) -> Result<Option<&Value>, RunError> {
        if namespace == "clojure.core" {
            return Ok(self.resolve_global(namespace, name));
        }
        let Some(var) = self.engine.var_root(namespace, name) else {
            return Ok(None);
        };
        if var.visibility == Visibility::Private && namespace != &*self.engine.namespace {
            return Err(self.error(span, format!("var: #'{namespace}/{name} is not public")));
        }
        Ok(Some(&var.value))
    }

    fn resolve_global(&self, namespace: &str, name: &str) -> Option<&Value> {
        self.engine.resolve_global(
            namespace,
            name,
            self.script.as_ref().map(|script| script.bindings),
        )
    }

    fn symbol_namespace<'a>(&'a self, namespace: &'a str) -> &'a str {
        self.namespace_alias(&self.engine.namespace, namespace)
            .unwrap_or(namespace)
    }

    fn namespace_alias(&self, namespace: &str, alias: &str) -> Option<&str> {
        self.engine
            .namespaces
            .get(namespace)?
            .aliases
            .get(alias)
            .map(AsRef::as_ref)
    }

    fn find_macro(&self, name: &str) -> Option<&Arc<TemplateMacro>> {
        let (namespace, local) = symbol_location(name);
        let current = &self.engine.namespace;
        let target = namespace
            .map(|name| self.namespace_alias(current, name).unwrap_or(name))
            .unwrap_or(current);
        self.engine.namespaces.get(target)?.macros.get(local)
    }

    fn symbol_value(&self, name: &str, span: Span) -> Result<Value, RunError> {
        let value = match symbol_location(name) {
            (Some(namespace), local) => {
                self.resolve_source_global(self.symbol_namespace(namespace), local, span)?
            }
            (None, local) => self.resolve_unqualified(local),
        };
        if let Some(value) = value {
            return Ok(value.clone());
        }
        if self.find_macro(name).is_some() {
            return Err(self.error(span, format!("Cannot take the value of macro {name}")));
        }
        if let Some(core) = self.core_reference(name).and_then(Builtin::named)
            && core != Builtin::MapEntry
        {
            return Ok(Value::Builtin(core));
        }
        if let Some(literal) = java::literal(name) {
            return Ok(literal);
        }
        Err(self.error(span, format!("Unable to resolve symbol: {name}")))
    }

    fn core_name<'name>(&self, symbol: &'name str) -> Option<&'name str> {
        if symbol_location(symbol).0.is_none()
            && (self.resolve(symbol).is_some() || self.find_macro(symbol).is_some())
        {
            return None;
        }
        self.core_reference(symbol)
    }

    // The evaluator and compiler have different lexical environments, but
    // apply the same namespace filter after their local and Var lookups.
    fn core_reference<'name>(&self, symbol: &'name str) -> Option<&'name str> {
        match symbol_location(symbol) {
            (Some("clojure.core"), name) => Some(name),
            (None, name) if !self.core_excluded(name) => Some(name),
            _ => None,
        }
    }

    fn core_excluded(&self, name: &str) -> bool {
        // The JVM preinstalls ns in every namespace independent of refer.
        name != "ns"
            && self
                .engine
                .namespaces
                .get(&self.engine.namespace)
                .is_some_and(|namespace| namespace.core_exclusions.contains(name))
    }

    fn call(
        &mut self,
        form: &Form,
        items: &[Form],
        top_level: bool,
        recur_arity: Option<usize>,
    ) -> Result<Outcome, RunError> {
        let Some((head, args)) = items.split_first() else {
            return self
                .collection(form.span, Value::list(Vec::new()))
                .map(Outcome::Value);
        };
        let Kind::Symbol(symbol) = &head.kind else {
            return self.dynamic_call(head, args, form.span);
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
            "let*" => {
                return self.binding_form(
                    form.span,
                    args,
                    recur_arity,
                    bindings::BindingForm::RawLet,
                );
            }
            "loop*" => {
                return self.binding_form(form.span, args, None, bindings::BindingForm::Loop);
            }
            "fn*" => return vm::compile_raw(self, head.span, args, None).map(Outcome::Value),
            "recur" => {
                recur::check_arity(recur_arity, args.len())
                    .map_err(|error| self.error(head.span, error))?;
                return self.values(args).map(Outcome::Recur);
            }
            "def" if top_level => return self.define(form.span, args).map(Outcome::Value),
            _ => {}
        }
        if let Some(template) = self.find_macro(symbol).cloned()
            && (symbol_location(symbol).0.is_some()
                || !self.locals.iter().any(|(local, _)| local == symbol))
        {
            return self.expand(
                Rewrite::User(symbol, template),
                head.span,
                args,
                top_level,
                recur_arity,
            );
        }
        let Some(core) = self.core_name(symbol) else {
            return self.dynamic_call(head, args, form.span);
        };
        match core {
            "let" => self.binding_form(form.span, args, recur_arity, bindings::BindingForm::Let),
            "letfn" => self.letfn(form.span, args, recur_arity),
            "loop" => self.binding_form(form.span, args, None, bindings::BindingForm::Loop),
            "if-let" | "when-let" => self.conditional_let(core, form.span, args, recur_arity),
            "lazy-seq" => {
                let thunk = vm::compile(self, form.span, &deferred_body(args, form.span), None)?;
                vm::call(
                    self,
                    Value::Builtin(Builtin::LazySeq),
                    vec![thunk],
                    head.span,
                    form.span,
                    Some(symbol),
                )
                .map(Outcome::Value)
            }
            "fn" => vm::compile(self, head.span, args, None).map(Outcome::Value),
            "defn" | "defn-" if top_level => self
                .define_function(core, head.span, args)
                .map(Outcome::Value),
            "defmacro" if top_level => self.define_macro(head.span, args).map(Outcome::Value),
            "->" | "->>" => self.expand(
                Rewrite::Thread(core == "->"),
                head.span,
                args,
                top_level,
                recur_arity,
            ),
            "vswap!" => self.expand(Rewrite::SwapVolatile, head.span, args, false, None),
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
                if builtin.requires_dispatch() || builtin.writes_state() {
                    let values = self.values(args)?;
                    return vm::call(
                        self,
                        Value::Builtin(builtin),
                        values,
                        head.span,
                        form.span,
                        Some(symbol),
                    )
                    .map(Outcome::Value);
                }
                builtin
                    .check_inline_arity(args.len())
                    .map_err(|message| self.error(form.span, message))?;
                // In tight loops the common unary and binary calls do not
                // need an argument-vector allocation.
                let result = match args {
                    [] => builtin.apply_with_state(&[], self.output, self.engine),
                    [a] => {
                        let a = self.form(a, false)?;
                        if builtin.consumes_lazy() && a.is_lazy_sequence() {
                            return vm::call(
                                self,
                                Value::Builtin(builtin),
                                vec![a],
                                head.span,
                                form.span,
                                Some(symbol),
                            )
                            .map(Outcome::Value);
                        }
                        builtin.apply_with_state(&[a], self.output, self.engine)
                    }
                    [a, b] => {
                        let a = self.form(a, false)?;
                        let b = self.form(b, false)?;
                        builtin.apply_with_state(&[a, b], self.output, self.engine)
                    }
                    _ => {
                        let values = self.values(args)?;
                        builtin.apply_with_state(&values, self.output, self.engine)
                    }
                };
                result
                    .map(Outcome::Value)
                    .map_err(|message| self.error(form.span, message))
            }
        }
    }

    fn expand(
        &mut self,
        rewrite: Rewrite<'_>,
        span: Span,
        args: &[Form],
        top_level: bool,
        recur_arity: Option<usize>,
    ) -> Result<Outcome, RunError> {
        let expansion = self.expansions.clone();
        let guard = expansion.enter().map_err(|error| self.error(span, error))?;
        let form = rewrite
            .expand(&guard, args, span)
            .map_err(|(span, error)| self.error(span, error))?;
        // The expanded call to an inlined builtin is compiled before the
        // reset receiver is evaluated by the reference macro.
        if matches!(rewrite, Rewrite::SwapVolatile)
            && let [_, callback, extra @ ..] = args
            && let Some(builtin) = callback
                .symbol()
                .and_then(|name| self.core_name(name))
                .and_then(Builtin::named)
        {
            builtin
                .check_inline_arity(extra.len() + 1)
                .map_err(|message| self.error(callback.span, message))?;
        }
        self.evaluate(&form, top_level, recur_arity)
    }

    fn dynamic_call(
        &mut self,
        head: &Form,
        args: &[Form],
        span: Span,
    ) -> Result<Outcome, RunError> {
        let function = self.form(head, false)?;
        let args = self.values(args)?;
        vm::call(self, function, args, head.span, span, head.symbol()).map(Outcome::Value)
    }

    fn values(&mut self, forms: &[Form]) -> Result<Vec<Value>, RunError> {
        forms.iter().map(|form| self.form(form, false)).collect()
    }

    fn short_circuit(
        &mut self,
        forms: &[Form],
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
        forms: &[Form],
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

    fn conditional_let(
        &mut self,
        name: &str,
        span: Span,
        args: &[Form],
        recur_arity: Option<usize>,
    ) -> Result<Outcome, RunError> {
        let branch = bindings::ConditionalLet::parse(name, args, span)
            .map_err(|(span, error)| self.error(span, error))?;
        let value = self.form(branch.init, false)?;
        if !value.truthy() {
            return self.body(branch.otherwise, false, recur_arity);
        }

        let scope = self.locals.len();
        let mut names = branch.pattern.names();
        let result = branch
            .pattern
            .shape()
            .unpack(value, |value| {
                let name = names.next().expect("one name per bound value");
                self.locals.push((name.to_owned(), value));
            })
            .map_err(|error| self.error(branch.pattern_span, error))
            .and_then(|()| self.body(branch.then, false, recur_arity));
        self.locals.truncate(scope);
        result
    }

    fn letfn(
        &mut self,
        span: Span,
        args: &[Form],
        recur_arity: Option<usize>,
    ) -> Result<Outcome, RunError> {
        let bindings =
            bindings::LetFn::parse(args, span).map_err(|(span, error)| self.error(span, error))?;
        let members = vm::bind_letfn(self, &bindings.members, span)?;
        let scope = self.locals.len();
        debug_assert_eq!(members.len(), bindings.members.len());
        self.locals.extend(
            bindings
                .members
                .iter()
                .zip(members)
                .map(|(decl, value)| (decl.name.to_owned(), value)),
        );
        let result = self.body(bindings.body, false, recur_arity);
        self.locals.truncate(scope);
        result
    }

    fn binding_form(
        &mut self,
        span: Span,
        args: &[Form],
        recur_arity: Option<usize>,
        kind: bindings::BindingForm,
    ) -> Result<Outcome, RunError> {
        let name = kind.name();
        let looping = kind == bindings::BindingForm::Loop;
        let Some((bindings, body)) = args.split_first() else {
            return Err(self.error(span, format!("{name} requires a binding vector")));
        };
        let Kind::Vector(bindings) = &bindings.kind else {
            return Err(self.error(bindings.span, format!("{name} requires a binding vector")));
        };
        let (pairs, []) = bindings.as_chunks::<2>() else {
            return Err(self.error(span, format!("{name} requires a value for each binding")));
        };
        let patterns = pairs
            .iter()
            .map(|[pattern, init]| kind.pattern(pattern).map(|p| (p, pattern.span, init)))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|(span, error)| self.error(span, error))?;
        if looping {
            // Validate even a dead branch in the compiled loop body before
            // evaluating any initializer.
            recur::validate_loop(
                pairs,
                body,
                |name| self.resolve(name).is_some(),
                |name| self.core_excluded(name) || self.find_macro(name).is_some(),
            )
            .map_err(|(span, error)| self.error(span, error))?;
        }
        let scope = self.locals.len();
        let result = (|| {
            for (pattern, span, init) in patterns {
                let value = self.form(init, false)?;
                let mut names = pattern.names();
                pattern
                    .shape()
                    .unpack(value, |value| {
                        let name = names.next().expect("one name per bound value");
                        self.locals.push((name.to_owned(), value));
                    })
                    .map_err(|error| self.error(span, error))?;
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

    fn define(&mut self, span: Span, args: &[Form]) -> Result<Value, RunError> {
        let [name, value] = args else {
            return Err(self.error(span, "Parenox requires a name and initializer for def"));
        };
        let name = binding_name(name)
            .ok_or_else(|| self.error(name.span, "def requires a simple symbol"))?;
        let value = if let Kind::List(items) = &value.kind
            && let Some((head, args)) = items.split_first()
            && let Some(symbol) = head.symbol()
            && (symbol == "fn*" || self.core_name(symbol) == Some("fn"))
        {
            if symbol == "fn*" {
                vm::compile_raw(self, head.span, args, Some(name))?
            } else {
                vm::compile(self, head.span, args, Some(name))?
            }
        } else {
            self.form(value, false)?
        };
        Ok(self.set_var(name, value, Visibility::Public))
    }

    fn define_function(
        &mut self,
        form: &str,
        span: Span,
        args: &[Form],
    ) -> Result<Value, RunError> {
        let Some((name, signature)) = args.split_first() else {
            return Err(self.error(span, format!("{form} requires a name and parameter vector")));
        };
        let name = binding_name(name)
            .ok_or_else(|| self.error(name.span, format!("{form} requires a simple symbol")))?;
        let signature = if matches!(
            signature.first().map(|form| &form.kind),
            Some(Kind::String(_))
        ) {
            &signature[1..]
        } else {
            signature
        };
        let signature = if let Some((attributes, rest)) = signature.split_first()
            && let Kind::Map(entries) = &attributes.kind
        {
            descriptive_function_attributes(attributes.span, entries)
                .map_err(|(span, error)| self.error(span, error))?;
            rest
        } else {
            signature
        };
        if let Some(token) = signature.first()
            && token.symbol().is_some()
        {
            return Err(self.error(token.span, format!("{form} requires a parameter vector")));
        }
        let value = vm::compile(self, span, signature, Some(name))?;
        let visibility = if form == "defn-" {
            Visibility::Private
        } else {
            Visibility::Public
        };
        Ok(self.set_var(name, value, visibility))
    }

    fn set_var(&mut self, name: &str, value: Value, visibility: Visibility) -> Value {
        let namespace = self.engine.namespace.clone();
        let scope = self.engine.namespaces.get_mut(&namespace).unwrap();
        scope.macros.remove(name);
        scope
            .vars
            .insert(name.into(), VarRoot { value, visibility });
        Value::Var {
            namespace,
            name: name.into(),
        }
    }

    fn define_macro(&mut self, span: Span, args: &[Form]) -> Result<Value, RunError> {
        let Some((name, signature)) = args.split_first() else {
            return Err(self.error(span, "defmacro requires a name"));
        };
        let name = binding_name(name)
            .ok_or_else(|| self.error(name.span, "defmacro requires a simple symbol"))?;
        let template = TemplateMacro::define(self, signature, span)?;
        let namespace = self.engine.namespace.clone();
        let scope = self.engine.namespaces.get_mut(&namespace).unwrap();
        scope.vars.remove(name);
        scope.macros.insert(name.into(), Arc::new(template));
        Ok(Value::Var {
            namespace,
            name: name.into(),
        })
    }

    fn error(&self, span: Span, message: impl Into<String>) -> RunError {
        RunError::new(Phase::Execution, message).at_file(self.path.to_owned(), Some(span))
    }
}

// Only descriptive literals are accepted. Compiler directives, computed
// attributes and reflection on Var metadata are not part of this subset.
fn descriptive_function_attributes(span: Span, entries: &[Form]) -> Result<(), (Span, String)> {
    let pairs = map_pairs(entries).map_err(|message| (span, message))?;
    let mut keys = BTreeSet::new();
    for [key, value] in pairs {
        let Some(name @ (":doc" | ":added" | ":arglists")) = key.keyword() else {
            return Err((
                key.span,
                "Parenox defn only supports :doc, :added and :arglists attributes".into(),
            ));
        };
        if !keys.insert(name) {
            return Err((key.span, format!("duplicate defn attribute {name}")));
        }
        let valid = match name {
            ":arglists" => matches!(
                &value.kind,
                Kind::Quote(literal) if matches!(literal.kind, Kind::List(_) | Kind::Vector(_))
            ),
            _ => matches!(value.kind, Kind::String(_)),
        };
        if !valid {
            return Err((
                value.span,
                format!("Parenox defn requires a literal for {name}"),
            ));
        }
    }
    Ok(())
}

// Function parameters are introduced synthetically; body spans remain those of the source.
fn deferred_body(body: &[Form], span: Span) -> Vec<Form> {
    let mut forms = Vec::with_capacity(body.len() + 1);
    forms.push(Form {
        kind: Kind::Vector(Vec::new()),
        span,
    });
    forms.extend_from_slice(body);
    forms
}

fn binding_name(form: &Form) -> Option<&str> {
    let Kind::Symbol(name) = &form.kind else {
        return None;
    };
    (!name.contains('/') && name != "&").then_some(name)
}

fn symbol_location(name: &str) -> (Option<&str>, &str) {
    if name != "/"
        && let Some((namespace, local)) = name.split_once('/')
    {
        return (Some(namespace), local);
    }
    (None, name)
}

fn map_pairs(entries: &[Form]) -> Result<&[[Form; 2]], String> {
    let (pairs, []) = entries.as_chunks::<2>() else {
        return Err("Map literal requires key/value pairs".into());
    };
    if pairs.len() > MAX_MAP_ENTRIES {
        return Err(format!(
            "Parenox supports up to {MAX_MAP_ENTRIES} entries in a map literal"
        ));
    }
    Ok(pairs)
}

fn check_map_key(key: &Value) -> Result<(), String> {
    key.is_scalar_map_key()
        .then_some(())
        .ok_or_else(|| "Parenox supports scalar map keys".into())
}

fn finish_map(result: Vec<(Value, Value)>) -> Result<Value, String> {
    for (index, (key, _)) in result.iter().enumerate() {
        if result[..index].iter().any(|(prior, _)| prior == key) {
            let printed = if *key == Value::Nil {
                "null".to_owned()
            } else {
                key.display(false).to_string()
            };
            return Err(format!("Duplicate key: {printed}"));
        }
    }
    Value::map(result).ok_or_else(|| "Parenox value nesting limit exceeded".into())
}
