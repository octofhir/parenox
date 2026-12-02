//! Local source roots and namespace load state for a run.
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parenox_classpath::{SourceArchive, namespace_resource};
use parenox_frontend::reader::{Conditionals, Form, Kind, Span};

use super::{
    Deadline, Engine, Evaluation, Namespace, Phase, RunError, ScriptBindings, ScriptContext, Value,
    binding_name, symbol_location,
};

const MAX_LOAD_DEPTH: usize = 32;

#[derive(Default)]
pub(super) struct Loader {
    roots: Vec<Root>,
    active: Vec<Arc<str>>,
    loaded: BTreeMap<Arc<str>, String>,
}

struct Source {
    origin: String,
    resource: String,
    text: String,
    conditionals: Conditionals<'static>,
}

enum Root {
    Directory(PathBuf),
    Archive {
        path: PathBuf,
        archive: Option<SourceArchive>,
    },
}

impl Root {
    fn open(path: &Path) -> Result<Self, RunError> {
        let project_error =
            |error| RunError::new(Phase::Project, format!("{}: {error}", path.display()));
        let resolved = path
            .canonicalize()
            .map_err(|error| project_error(error.to_string()))?;
        let info = fs::metadata(&resolved).map_err(|error| project_error(error.to_string()))?;
        if info.is_dir() {
            return Ok(Self::Directory(resolved));
        }
        if info.is_file() && path.extension().is_some_and(|ext| ext == "jar") {
            return Ok(Self::Archive {
                path: resolved,
                archive: None,
            });
        }
        Err(project_error(
            "expected a source directory or .jar file".into(),
        ))
    }

    fn read(&mut self, resource: &str) -> Result<Option<(String, String)>, String> {
        match self {
            Self::Directory(root) => read_directory(root, resource),
            Self::Archive { path, archive } => {
                let path_text = source_path(path)?;
                let archive = match archive {
                    Some(archive) => archive,
                    None => archive.insert(SourceArchive::open(path).map_err(|error| {
                        format!("{path_text}: cannot open source JAR: {error}")
                    })?),
                };
                match archive.read_resource(resource) {
                    Ok(text) => Ok(text.map(|text| (format!("{path_text}!/{resource}"), text))),
                    Err(error) => Err(format!("{path_text}!/{resource}: {error}")),
                }
            }
        }
    }
}

fn read_directory(root: &Path, resource: &str) -> Result<Option<(String, String)>, String> {
    let candidate = root.join(resource);
    let path = match candidate.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("{}: {error}", candidate.display())),
    };
    if !path.starts_with(root) {
        return Err(format!(
            "{} resolves outside source root {}",
            candidate.display(),
            root.display()
        ));
    }
    if !path.is_file() {
        return Err(format!(
            "{}: expected a namespace source file",
            candidate.display()
        ));
    }
    let origin = source_path(&path)?.to_owned();
    let text = fs::read_to_string(&path).map_err(|error| format!("{origin}: {error}"))?;
    Ok(Some((origin, text)))
}

fn source_path(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| format!("{}: source path must be UTF-8", path.display()))
}

impl Loader {
    pub(super) fn open(project: &Path, roots: &[PathBuf]) -> Result<Self, RunError> {
        let roots = roots
            .iter()
            .map(|path| Root::open(&project.join(path)))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            roots,
            ..Self::default()
        })
    }

    fn find(&mut self, namespace: &str) -> Result<Source, String> {
        // Clojure's classpath lookup searches for a .clj resource first.
        for (portable, conditionals) in [
            (false, Conditionals::Reject),
            (true, Conditionals::Select(":clj")),
        ] {
            let resource =
                namespace_resource(namespace, portable).expect("validated local namespace");
            for root in &mut self.roots {
                if let Some((origin, text)) = root.read(&resource)? {
                    return Ok(Source {
                        origin,
                        resource,
                        text,
                        conditionals,
                    });
                }
            }
        }
        Err(format!(
            "Cannot find namespace {namespace} (.clj or .cljc) on source roots"
        ))
    }

    pub(super) fn load(
        &mut self,
        engine: &mut Engine,
        namespace: &str,
        site: Option<(&str, Span)>,
        arguments: &Value,
        output: &mut dyn std::io::Write,
        deadline: Deadline,
    ) -> Result<String, RunError> {
        deadline.check()?;
        let load_error = |error| {
            let error = RunError::new(Phase::Load, error);
            if let Some((file, span)) = site {
                error.at_file(file.to_owned(), Some(span))
            } else {
                error
            }
        };
        if self.active.iter().any(|name| &**name == namespace) {
            let mut chain: Vec<_> = self.active.iter().map(|name| &**name).collect();
            chain.push(namespace);
            return Err(load_error(format!(
                "Cyclic namespace load: {}",
                chain.join(" -> ")
            )));
        }
        if let Some(path) = self.loaded.get(namespace) {
            return Ok(path.clone());
        }
        if self.active.len() == MAX_LOAD_DEPTH {
            return Err(load_error(format!(
                "Parenox namespace load depth limit ({MAX_LOAD_DEPTH}) exceeded"
            )));
        }
        let Source {
            origin,
            resource,
            text,
            conditionals,
        } = self.find(namespace).map_err(load_error)?;
        let library_bindings = ScriptBindings {
            file: Value::String(resource.into()),
            arguments: arguments.clone(),
        };
        let namespace: Arc<str> = namespace.into();
        let caller = engine.namespace.clone();
        let previous = engine.namespaces.remove(&namespace);
        self.active.push(namespace.clone());
        let result = engine.eval_source(
            &text,
            &origin,
            conditionals,
            Some(ScriptContext {
                bindings: &library_bindings,
                loader: self,
                expected_namespace: Some(&namespace),
            }),
            output,
            deadline,
        );
        engine.namespace = caller;
        self.active.pop();
        match result {
            Ok(_) => {
                self.loaded.insert(namespace, origin.clone());
                Ok(origin)
            }
            Err(error) => {
                engine.namespaces.remove(&namespace);
                if let Some(previous) = previous {
                    engine.namespaces.insert(namespace, previous);
                }
                Err(error)
            }
        }
    }
}

struct Require<'a> {
    namespace: &'a str,
    alias: Option<&'a str>,
    span: Span,
}

type SyntaxError = (Span, String);

pub(super) fn declaration_name(form: &Form) -> Option<&str> {
    let Kind::List(items) = &form.kind else {
        return None;
    };
    let [operator, name, ..] = &items[..] else {
        return None;
    };
    (matches!(&operator.kind, Kind::Symbol(symbol)
        if symbol == "ns" || symbol == "clojure.core/ns"))
    .then(|| name.symbol())
    .flatten()
}

struct Declaration<'a> {
    name: &'a str,
    requires: Vec<Require<'a>>,
    excluded_core: BTreeSet<&'a str>,
}

fn declaration(span: Span, args: &[Form]) -> Result<Declaration<'_>, SyntaxError> {
    let [name, clauses @ ..] = args else {
        return Err((span, "ns requires a namespace symbol".into()));
    };
    let name_text = binding_name(name)
        .filter(|name| !name.contains(':') && *name != "clojure.core")
        .ok_or((name.span, "Parenox requires a user namespace symbol".into()))?;
    // Namespace documentation is inert text, not an expression or a clause.
    let clauses = match clauses {
        [
            Form {
                kind: Kind::String(_),
                ..
            },
            clauses @ ..,
        ] => clauses,
        _ => clauses,
    };
    let mut requires = Vec::new();
    let mut excluded_core = None;
    for clause in clauses {
        let items = match &clause.kind {
            Kind::List(items) => items,
            Kind::String(_) => {
                return Err((
                    clause.span,
                    "ns allows one docstring immediately after its namespace name".into(),
                ));
            }
            Kind::Map(_) => {
                return Err((
                    clause.span,
                    "Parenox does not support namespace attribute maps".into(),
                ));
            }
            _ => return Err((clause.span, unsupported_ns())),
        };
        let [key, specs @ ..] = &items[..] else {
            return Err((clause.span, unsupported_ns()));
        };
        match key.keyword() {
            Some(":require") => {
                for spec in specs {
                    requires.push(require_spec(spec)?);
                }
            }
            Some(":refer-clojure") if excluded_core.is_none() => {
                excluded_core = Some(refer_clojure_exclusions(clause.span, specs)?);
            }
            Some(":refer-clojure") => {
                return Err((
                    key.span,
                    "Parenox supports one :refer-clojure clause in ns".into(),
                ));
            }
            _ => return Err((key.span, unsupported_ns())),
        }
    }
    Ok(Declaration {
        name: name_text,
        requires,
        excluded_core: excluded_core.unwrap_or_default(),
    })
}

fn unsupported_ns() -> String {
    "Parenox supports only :require and :refer-clojure :exclude clauses in ns".into()
}

fn refer_clojure_exclusions(span: Span, forms: &[Form]) -> Result<BTreeSet<&str>, SyntaxError> {
    let unsupported = |span| {
        (
            span,
            "Parenox requires (:refer-clojure :exclude [symbols])".into(),
        )
    };
    let [option, names] = forms else {
        return Err(unsupported(span));
    };
    if option.keyword() != Some(":exclude") {
        return Err(unsupported(option.span));
    }
    let Kind::Vector(names) = &names.kind else {
        return Err(unsupported(names.span));
    };
    names
        .iter()
        .map(|form| match &form.kind {
            Kind::Symbol(name) if symbol_location(name).0.is_none() => Ok(name.as_str()),
            _ => Err((
                form.span,
                "Parenox requires unqualified symbols in :refer-clojure :exclude".into(),
            )),
        })
        .collect()
}

fn require_spec(form: &Form) -> Result<Require<'_>, SyntaxError> {
    let (namespace, alias) = match &form.kind {
        Kind::Symbol(_) => (form, None),
        Kind::Vector(items) => match &items[..] {
            [namespace] => (namespace, None),
            [namespace, option, alias] => {
                if option.keyword() != Some(":as") {
                    return Err((option.span, unsupported_spec()));
                }
                (namespace, Some(alias))
            }
            _ => return Err((form.span, unsupported_spec())),
        },
        _ => return Err((form.span, unsupported_spec())),
    };
    let namespace = binding_name(namespace)
        .filter(|name| crate::valid_resource_namespace(name))
        .ok_or((
            namespace.span,
            "Parenox requires a local namespace name".into(),
        ))?;
    let alias = alias
        .map(|form| {
            binding_name(form)
                .filter(|name| !name.contains(':') && *name != "clojure.core")
                .ok_or((form.span, "Parenox requires a simple alias symbol".into()))
        })
        .transpose()?;
    Ok(Require {
        namespace,
        alias,
        span: form.span,
    })
}

fn unsupported_spec() -> String {
    "Parenox requires namespace, [namespace], or [namespace :as alias] in :require".into()
}

impl Evaluation<'_, '_, '_> {
    pub(super) fn change_namespace(
        &mut self,
        span: Span,
        args: &[Form],
    ) -> Result<Value, RunError> {
        let Declaration {
            name,
            requires,
            excluded_core,
        } = declaration(span, args).map_err(|(span, error)| self.error(span, error))?;
        let namespace: Arc<str> = name.into();
        if self
            .script
            .as_ref()
            .is_some_and(|script| script.expected_namespace.is_some())
            && std::mem::replace(&mut self.entered_namespace, true)
        {
            return Err(self.error(span, "A loaded namespace file may declare ns only once"));
        }
        if !requires.is_empty() && self.script.is_none() {
            return Err(self.error(
                span,
                "Local namespace loading requires run with source roots",
            ));
        }

        // Reject alias conflicts before running any dependency from this declaration.
        let mut declared_aliases = BTreeMap::new();
        let existing = self.engine.namespaces.get(name);
        for spec in &requires {
            let Some(alias) = spec.alias else { continue };
            let previous = declared_aliases
                .insert(alias, spec.namespace)
                .or_else(|| existing?.aliases.get(alias).map(|name| &**name));
            if let Some(previous) = previous
                && previous != spec.namespace
            {
                return Err(self.error(
                    spec.span,
                    format!(
                        "Alias {alias} already refers to {previous}, not {}",
                        spec.namespace
                    ),
                ));
            }
        }
        match self.engine.namespaces.entry(namespace.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(Namespace {
                    core_exclusions: excluded_core.into_iter().map(str::to_owned).collect(),
                    ..Namespace::default()
                });
            }
            Entry::Occupied(mut entry) => {
                // refer only adds mappings; it does not unmap earlier references.
                entry
                    .get_mut()
                    .core_exclusions
                    .retain(|name| excluded_core.contains(name.as_str()));
            }
        }
        self.engine.namespace = namespace.clone();
        let Some(script) = self.script.as_mut() else {
            return Ok(Value::Nil);
        };
        // A successful script-level ns is already available to subsequent requires.
        // Re-declaring it does not start a new load. Required files are registered
        // by Loader::load only after their bodies finish.
        let loading_entry =
            script.expected_namespace.is_none() && !script.loader.loaded.contains_key(&namespace);
        if loading_entry {
            script.loader.active.push(namespace.clone());
        }
        let result = (|| {
            for spec in requires {
                let script = self.script.as_mut().expect("script run for requires");
                script.loader.load(
                    self.engine,
                    spec.namespace,
                    Some((self.path, spec.span)),
                    &script.bindings.arguments,
                    self.output,
                    self.deadline,
                )?;
                if let Some(alias) = spec.alias {
                    self.engine
                        .namespaces
                        .get_mut(name)
                        .unwrap()
                        .aliases
                        .insert(alias.into(), spec.namespace.into());
                }
            }
            Ok(Value::Nil)
        })();
        if loading_entry {
            let loader = &mut *self.script.as_mut().unwrap().loader;
            loader.active.pop();
            if result.is_ok() {
                loader.loaded.insert(namespace, self.path.to_owned());
            }
        }
        result
    }
}
