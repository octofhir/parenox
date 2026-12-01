//! Built-in Clojure source rules. No namespace resolution or macro expansion.

mod config;
mod jvm_forms;

use parenox_frontend::reader::{self, Conditionals, Form, Kind, ReadErrorKind, Span};

pub use config::Config;

#[derive(Clone, Copy, Debug, Default)]
pub enum Language {
    #[default]
    Clojure,
    ClojureScript,
    /// A portable source file, linted with the JVM branch selected.
    Cljc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Warning,
    Error,
}

impl Level {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Warning => "warning",
            Self::Error => "error",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    EmptyDo,
    IdenticalIfLiterals,
    ConstantIfTest,
    UnusedBinding,
    UnreachableDoTail,
    ShadowedLetBinding,
    DiscardedPureDoValue,
    ReaderError,
    ReaderUnsupported,
}

impl Code {
    pub const fn name(self) -> &'static str {
        match self {
            Self::EmptyDo => "empty-do",
            Self::IdenticalIfLiterals => "identical-if-literals",
            Self::ConstantIfTest => "constant-if-test",
            Self::UnusedBinding => "unused-binding",
            Self::UnreachableDoTail => "unreachable-do-tail",
            Self::ShadowedLetBinding => "shadowed-let-binding",
            Self::DiscardedPureDoValue => "discarded-pure-do-value",
            Self::ReaderError => "reader-error",
            Self::ReaderUnsupported => "reader-unsupported",
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Finding {
    pub code: Code,
    pub level: Level,
    pub span: Span,
    pub message: String,
}

/// Lint the complete forms before the first reader error, then report that error.
/// Source positions use the frontend's zero-based byte offsets and one-based
/// lines and columns.
pub fn lint(source: &str, language: Language) -> Vec<Finding> {
    lint_with_config(source, language, &Config::default())
}

/// Apply configured rule levels. Reader failures always remain errors.
pub fn lint_with_config(source: &str, language: Language, config: &Config) -> Vec<Finding> {
    let conditionals = match language {
        Language::Clojure | Language::ClojureScript => Conditionals::Reject,
        Language::Cljc => Conditionals::Select(":clj"),
    };
    let (forms, error) = reader::read_prefix(source, conditionals);
    let mut lint = Linter {
        source,
        config,
        findings: Vec::new(),
    };
    lint.visit_all(&forms);
    if !matches!(language, Language::ClojureScript) {
        jvm_forms::check(&forms, config, &mut lint.findings);
    }
    if let Some(error) = error {
        lint.findings.push(Finding {
            code: match error.kind {
                ReadErrorKind::Invalid => Code::ReaderError,
                ReadErrorKind::Unchecked => Code::ReaderUnsupported,
            },
            level: Level::Error,
            span: error.span,
            message: error.message,
        });
    }
    lint.findings
}

struct Linter<'a> {
    source: &'a str,
    config: &'a Config,
    findings: Vec<Finding>,
}

impl Linter<'_> {
    fn report(&mut self, code: Code, form: &Form, message: &str) {
        let Some(level) = self.config.level(code) else {
            return;
        };
        self.findings.push(Finding {
            code,
            level,
            span: form.without_metadata().span,
            message: message.into(),
        });
    }

    fn visit(&mut self, form: &Form) {
        match &form.without_metadata().kind {
            Kind::List(items) => self.visit_list(items),
            Kind::AnonymousFunction(f) => self.visit_list(&f.body),
            Kind::Vector(items) | Kind::Map(items) | Kind::Set(items) => self.visit_all(items),
            Kind::AutoNamespacedMap { entries, .. } => self.visit_all(entries),
            _ => {}
        }
    }

    fn visit_all(&mut self, forms: &[Form]) {
        for form in forms {
            self.visit(form);
        }
    }

    fn visit_list(&mut self, items: &[Form]) {
        let Some((head, args)) = items.split_first() else {
            return;
        };
        match head.symbol() {
            Some("do") => {
                if args.is_empty() {
                    self.report(Code::EmptyDo, head, "Empty do always returns nil");
                }
                self.visit_all(args);
            }
            Some("if") => self.visit_if(head, args),
            Some("throw" | "recur") => self.visit_all(args),
            Some("def") => {
                if let [_, init] | [_, _, init] = args {
                    self.visit(init);
                }
            }
            Some("let*" | "loop*") => self.visit_bindings(args),
            Some("fn*") => self.visit_fn(args),
            Some(head) => self.visit_core_macro(head, args),
            // A computed call's operator is an expression. Its operands can
            // also be linted: the Clojure macro dispatcher requires a symbol.
            None => self.visit_all(items),
        }
    }

    fn visit_if(&mut self, head: &Form, args: &[Form]) {
        if let [_, then, else_] = args
            && self.same_literal(then, else_)
        {
            self.report(
                Code::IdenticalIfLiterals,
                head,
                "Both if branches return the same literal",
            );
        }
        if let [test, _] | [test, _, _] = args {
            let message = match test.kind {
                Kind::Bool(true) => Some("This if test is always truthy"),
                Kind::Bool(false) | Kind::Nil => Some("This if test is always falsey"),
                _ => None,
            };
            if let Some(message) = message {
                self.report(Code::ConstantIfTest, test, message);
            }
        }
        self.visit_all(args);
    }

    fn visit_core_macro(&mut self, spelling: &str, args: &[Form]) {
        let name = spelling
            .strip_prefix("clojure.core/")
            .or_else(|| spelling.strip_prefix("cljs.core/"))
            .unwrap_or(spelling);
        match name {
            "let" | "loop" | "binding" | "with-open" | "if-let" | "when-let" | "if-some"
            | "when-some" => self.visit_bindings(args),
            "fn" => self.visit_fn(args),
            "defn" | "defn-" => {
                if let [name, remaining @ ..] = args
                    && name.symbol().is_some()
                {
                    let remaining = strip_first(remaining, Form::is_string);
                    let remaining = strip_first(remaining, |form| form.map().is_some());
                    self.visit_fn(remaining);
                }
            }
            "case" => {
                if let Some((test, branches)) = args.split_first() {
                    self.visit(test);
                    let (pairs, default) = branches.as_chunks::<2>();
                    for [_, branch] in pairs {
                        self.visit(branch);
                    }
                    self.visit_all(default);
                }
            }
            // These core macros consume all of their arguments as expressions.
            "and" | "or" | "when" | "when-not" | "if-not" | "cond" => self.visit_all(args),
            // Unknown symbols (including quote, comment and ns) need name
            // resolution: their operands may be macro data, not expressions.
            _ => {}
        }
    }

    fn visit_bindings(&mut self, args: &[Form]) {
        if let Some((bindings, body)) = args.split_first()
            && let Some(bindings) = bindings.vector()
        {
            for [_, value] in bindings.as_chunks::<2>().0 {
                self.visit(value);
            }
            self.visit_all(body);
        }
    }

    fn visit_fn(&mut self, args: &[Form]) {
        let args = strip_first(args, |form| form.symbol().is_some());
        if args.first().is_some_and(|form| form.vector().is_some()) {
            self.visit_fn_arity(args);
        } else {
            for arity in args {
                if let Kind::List(clause) = &arity.without_metadata().kind {
                    self.visit_fn_arity(clause);
                }
            }
        }
    }

    fn visit_fn_arity(&mut self, args: &[Form]) {
        if let Some((parameters, body)) = args.split_first()
            && parameters.vector().is_some()
        {
            // Skip the pre/post condition map in a function signature. A
            // single map expression, however, is the actual return value.
            let body = if body.len() > 1 {
                strip_first(body, |form| form.map().is_some())
            } else {
                body
            };
            self.visit_all(body);
        }
    }

    fn same_literal(&self, left: &Form, right: &Form) -> bool {
        match (&left.kind, &right.kind) {
            (Kind::Nil, Kind::Nil) => true,
            (Kind::Bool(left), Kind::Bool(right)) => left == right,
            (Kind::Character(left), Kind::Character(right)) => left == right,
            (Kind::String(left), Kind::String(right))
            | (Kind::Keyword(left), Kind::Keyword(right)) => left == right,
            (Kind::Utf16String(left), Kind::Utf16String(right)) => left == right,
            (Kind::Number, Kind::Number) => {
                let left = &self.source[left.span.start.offset..left.span.end.offset];
                let right = &self.source[right.span.start.offset..right.span.end.offset];
                left == right
            }
            _ => false,
        }
    }
}

fn strip_first(forms: &[Form], test: impl FnOnce(&Form) -> bool) -> &[Form] {
    match forms.split_first() {
        Some((head, tail)) if test(head) => tail,
        _ => forms,
    }
}
