//! Built-in Clojure source rules. No namespace resolution or macro expansion.

mod call_rules;
mod config;
mod docstrings;
mod jvm_forms;
mod namespace_aliases;
mod namespace_declaration;
mod namespace_imports;
mod written_forms;

use parenox_frontend::reader::{self, Conditionals, Form, Kind, ReadErrorKind, Span};

pub use call_rules::JvmFunctionEvidence;
pub use config::Config;
use config::{CljcBranches, RuleLevels};

#[derive(Clone, Copy, Debug, Default)]
pub enum Language {
    #[default]
    Clojure,
    ClojureScript,
    /// A portable source file, linted with the configured branches.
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
    UnusedAlias,
    UnusedImport,
    DuplicateRefer,
    DocstringLeadingTrailingWhitespace,
    SingleKeyIn,
    ReduceWithoutInit,
    ReaderError,
    ReaderUnsupported,
}

impl Code {
    /// Stable rule catalog, including diagnostics produced by the reader.
    pub const ALL: &'static [Self] = &[
        Self::EmptyDo,
        Self::IdenticalIfLiterals,
        Self::ConstantIfTest,
        Self::UnusedBinding,
        Self::UnreachableDoTail,
        Self::ShadowedLetBinding,
        Self::DiscardedPureDoValue,
        Self::UnusedAlias,
        Self::UnusedImport,
        Self::DuplicateRefer,
        Self::DocstringLeadingTrailingWhitespace,
        Self::SingleKeyIn,
        Self::ReduceWithoutInit,
        Self::ReaderError,
        Self::ReaderUnsupported,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::EmptyDo => "empty-do",
            Self::IdenticalIfLiterals => "identical-if-literals",
            Self::ConstantIfTest => "constant-if-test",
            Self::UnusedBinding => "unused-binding",
            Self::UnreachableDoTail => "unreachable-do-tail",
            Self::ShadowedLetBinding => "shadowed-let-binding",
            Self::DiscardedPureDoValue => "discarded-pure-do-value",
            Self::UnusedAlias => "unused-alias",
            Self::UnusedImport => "unused-import",
            Self::DuplicateRefer => "duplicate-refer",
            Self::DocstringLeadingTrailingWhitespace => "docstring-leading-trailing-whitespace",
            Self::SingleKeyIn => "single-key-in",
            Self::ReduceWithoutInit => "reduce-without-init",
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
    lint_configured(source, language, config, None)
}

/// Require declaration evidence for ordinary external call models. Manual
/// function models are not used as a fallback if evidence is missing.
pub fn lint_with_function_evidence(
    source: &str,
    language: Language,
    config: &Config,
    evidence: &JvmFunctionEvidence,
) -> Vec<Finding> {
    lint_configured(source, language, config, Some(evidence))
}

fn lint_configured(
    source: &str,
    language: Language,
    config: &Config,
    evidence: Option<&JvmFunctionEvidence>,
) -> Vec<Finding> {
    let (clj, cljs) = match language {
        Language::Clojure => (Some(Conditionals::Reject), None),
        Language::ClojureScript => (None, Some(Conditionals::Reject)),
        Language::Cljc => match config.cljc_branches {
            CljcBranches::Clj => (Some(Conditionals::Select(":clj")), None),
            CljcBranches::Cljs => (None, Some(Conditionals::Select(":cljs"))),
            CljcBranches::Both if source.contains("#?") => (
                Some(Conditionals::Select(":clj")),
                Some(Conditionals::Select(":cljs")),
            ),
            // No reader conditional means the generic rules see the same forms.
            CljcBranches::Both => (Some(Conditionals::Select(":clj")), None),
        },
    };
    let clj = clj.map(|conditional| reader::read_prefix(source, conditional));
    let cljs = cljs.map(|conditional| reader::read_prefix(source, conditional));
    let branches = [&clj, &cljs];
    let namespace = if config.has_namespace_rules() {
        namespace_declaration::selected_namespace(
            branches
                .into_iter()
                .flatten()
                .map(|(forms, error)| error.is_none().then_some(forms.as_slice())),
        )
    } else {
        None
    };
    let rules = config.levels(namespace);
    let mut lint = Linter {
        source,
        rules,
        findings: Vec::new(),
    };
    if let Some(level) = rules.level(Code::DuplicateRefer) {
        for (forms, _) in branches.into_iter().flatten() {
            namespace_declaration::check_duplicate_refer(forms, level, &mut lint.findings);
        }
    }
    if let Some((forms, error)) = &clj {
        lint.visit_all(forms);
        jvm_forms::check(forms, rules, &mut lint.findings);
        if error.is_none()
            && let Some(level) = rules.level(Code::UnusedImport)
        {
            namespace_imports::check(forms, level, &mut lint.findings);
        }
        let unavailable = JvmFunctionEvidence::default();
        let evidence = evidence.map(|evidence| {
            if error.is_none() {
                evidence
            } else {
                &unavailable
            }
        });
        call_rules::check(
            forms,
            error.is_none(),
            rules,
            config,
            evidence,
            &mut lint.findings,
        );
    }
    if let Some((forms, _)) = &cljs {
        lint.visit_all(forms);
    }
    if let Some(level) = rules.level(Code::DocstringLeadingTrailingWhitespace) {
        let before = lint.findings.len();
        for (forms, _) in branches.into_iter().flatten() {
            docstrings::check(forms, level, &mut lint.findings);
        }
        if lint.findings.len() != before {
            lint.findings
                .sort_by_key(|finding| finding.span.start.offset);
        }
    }
    let alias = rules.level(Code::UnusedAlias);
    let base_alias = if namespace.is_some() {
        config.levels(None).level(Code::UnusedAlias)
    } else {
        alias
    };
    if (alias.is_some() || base_alias.is_some())
        && branches
            .into_iter()
            .flatten()
            .all(|(_, error)| error.is_none())
    {
        namespace_aliases::check(
            source,
            language,
            clj.as_ref().map(|(forms, _)| forms.as_slice()),
            cljs.as_ref().map(|(forms, _)| forms.as_slice()),
            |other| {
                // This rule reads both dialects even if the others check just one.
                if alias != base_alias
                    && config.cljc_branches != CljcBranches::Both
                    && other.is_some_and(|forms| {
                        namespace_declaration::single_namespace(forms) != namespace
                    })
                {
                    base_alias
                } else {
                    alias
                }
            },
            &mut lint.findings,
        );
    }
    for error in [clj, cljs]
        .into_iter()
        .flatten()
        .filter_map(|(_, error)| error)
    {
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
    if matches!(language, Language::Cljc) && config.cljc_branches == CljcBranches::Both {
        // Sort equal positions consistently so exact copies become adjacent.
        lint.findings
            .sort_unstable_by(|left, right| finding_order(left).cmp(&finding_order(right)));
        lint.findings.dedup();
    }
    lint.findings
}

fn finding_order(
    finding: &Finding,
) -> (usize, usize, usize, usize, usize, usize, &str, &str, &str) {
    let start = finding.span.start;
    let end = finding.span.end;
    (
        start.offset,
        end.offset,
        start.line(),
        start.column(),
        end.line(),
        end.column(),
        finding.code.name(),
        finding.level.name(),
        finding.message.as_str(),
    )
}

struct Linter<'a> {
    source: &'a str,
    rules: RuleLevels<'a>,
    findings: Vec<Finding>,
}

impl Linter<'_> {
    fn report(&mut self, code: Code, form: &Form, message: &str) {
        let Some(level) = self.rules.level(code) else {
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
                for expression in case_expressions(args) {
                    self.visit(expression);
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
        function_bodies(args, |body| self.visit_all(body));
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

fn function_bodies(args: &[Form], mut visit: impl FnMut(&[Form])) {
    let args = strip_first(args, |form| form.symbol().is_some());
    let mut visit_arity = |forms: &[Form]| {
        if let Some((parameters, body)) = forms.split_first()
            && parameters.vector().is_some()
        {
            // Skip the pre/post condition map in a function signature. A
            // single map expression, however, is the actual return value.
            let body = if body.len() > 1 {
                strip_first(body, |form| form.map().is_some())
            } else {
                body
            };
            visit(body);
        }
    };
    if args.first().is_some_and(|form| form.vector().is_some()) {
        visit_arity(args);
    } else {
        for arity in args {
            if let Kind::List(clause) = &arity.without_metadata().kind {
                visit_arity(clause);
            }
        }
    }
}

fn case_expressions(args: &[Form]) -> impl Iterator<Item = &Form> {
    args.split_first().into_iter().flat_map(|(test, branches)| {
        let (pairs, default) = branches.as_chunks::<2>();
        // Dispatch labels, including lists of labels, are literal data.
        std::iter::once(test)
            .chain(pairs.iter().map(|[_, result]| result))
            .chain(default)
    })
}
