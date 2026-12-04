//! Built-in call rules in known JVM expression positions. No macro expansion.

mod function_evidence;
mod local_functions;
mod local_protocols;
mod macro_imports;
mod test_imports;

use std::collections::BTreeSet;

use parenox_frontend::reader::{Form, Kind, Position, Span};

use crate::config::RuleLevels;
use crate::namespace_declaration::{leading_namespace, single_namespace};
use crate::{Code, Config, Finding, Level, case_expressions, function_bodies, strip_first};
pub use function_evidence::JvmFunctionEvidence;
use local_functions::{LocalFunctions, reflection_flag};
use local_protocols::LocalProtocols;
use macro_imports::CallImports;
use test_imports::{TestForm, TestImports};

const CORE: &str = "clojure.core/";

pub(super) fn check(
    forms: &[Form],
    complete: bool,
    rules: RuleLevels<'_>,
    config: &Config,
    function_evidence: Option<&JvmFunctionEvidence>,
    findings: &mut Vec<Finding>,
) {
    let single_key_in = rules.level(Code::SingleKeyIn);
    let reduce_without_init = rules.level(Code::ReduceWithoutInit);
    if single_key_in.is_none() && reduce_without_init.is_none() {
        return;
    }
    let Some((name, clauses, body)) = leading_namespace(forms) else {
        return;
    };
    if matches!(name, "clojure.core" | "clojure.test") || single_namespace(forms).is_none() {
        return;
    }
    let core_exclusions = core_exclusions(&forms[0], clauses);
    let mut names = WrittenNames {
        bare_is_visible: !clauses.iter().any(|clause| {
            !core_exclusions
                .as_ref()
                .is_some_and(|exclusions| std::ptr::eq(exclusions.clause, clause))
                && unknown_core_imports(clause)
        }),
        core_exclusions,
        ..WrittenNames::default()
    };
    if single_key_in.is_some() && names.bare_is_visible && inert_namespace_prelude(&forms[0]) {
        names.local_functions = LocalFunctions::candidates(body);
    }
    if !body.iter().all(|form| names.collect(form)) {
        return;
    }
    if names.core_exclusions.is_some() && names.mutates_namespaces {
        names.bare_is_visible = false;
    }
    // Refers are written in the ns form, so only body bindings can shadow
    // an otherwise unambiguous test import here.
    let tests = TestImports::from_clauses(clauses, names.bare_is_visible, &names.possibly_bound);
    let imports = if (!config.macro_bodies.is_empty() || config.has_function_calls())
        && !names.mutates_namespaces
    {
        CallImports::from_clauses(&forms[0], clauses, &names.possibly_bound, config)
            .unwrap_or_default()
    } else {
        CallImports::default()
    };
    if !names.collect_namespace(&forms[0]) {
        return;
    }
    if !names.local_functions.is_empty()
        && (!names.bare_is_visible
            || names.possibly_bound.contains("clojure.core")
            || !body
                .iter()
                .all(|form| local_functions::stock_top_level(form, &names)))
    {
        names.local_functions.clear();
    }
    let stock_core_calls = complete
        && reduce_without_init.is_some()
        && names.bare_is_visible
        // The JVM macro recursively spells clojure.core/cond, even when
        // the first invocation was bare.
        && !names.possibly_bound.contains("clojure.core")
        && inert_namespace_prelude(&forms[0])
        && body.iter().all(function_evidence::inspectable_core_calls);
    let protocols = stock_core_calls
        .then(|| LocalProtocols::from_body(body, &names, &forms[0], clauses))
        .flatten();
    let legacy_functions = function_evidence.is_none();
    let evidence = function_evidence.filter(|evidence| {
        single_key_in.is_some()
            && !evidence.is_empty()
            && !evidence.contains_namespace(name)
            && !names.mutates_namespaces
            && function_evidence::static_namespace(&forms[0], clauses)
            && body.iter().all(function_evidence::inspectable)
    });
    let before = findings.len();
    Walk {
        names,
        tests,
        imports,
        config,
        evidence,
        legacy_functions,
        stock_core_calls,
        protocols,
        single_key_in,
        reduce_without_init,
        allow_lexical_call_proof: true,
        findings,
    }
    .visit_all(body);
    if findings.len() != before {
        findings.sort_by_key(|finding| finding.span.start.offset);
    }
}

struct CoreExclusions<'a> {
    clause: &'a Form,
    names: BTreeSet<&'a str>,
}

fn core_exclusions<'a>(declaration: &Form, clauses: &'a [Form]) -> Option<CoreExclusions<'a>> {
    let mut clauses = clauses.iter().filter_map(|clause| {
        let Kind::List(items) = &clause.without_metadata().kind else {
            return None;
        };
        let (head, args) = items.split_first()?;
        (head.keyword() == Some(":refer-clojure")).then_some((clause, args))
    });
    let (clause, [key, names]) = clauses.next()? else {
        return None;
    };
    if key.keyword() != Some(":exclude")
        || clauses.next().is_some()
        || !inert_namespace_prelude(declaration)
    {
        return None;
    }
    let (Kind::Vector(items) | Kind::List(items)) = &names.without_metadata().kind else {
        return None;
    };
    let mut names = BTreeSet::new();
    for form in items {
        // single_namespace already validates that every entry is a simple symbol.
        if !names.insert(form.symbol()?) {
            return None;
        }
    }
    Some(CoreExclusions { clause, names })
}

fn inert_namespace_prelude(declaration: &Form) -> bool {
    let Kind::List(forms) = &declaration.kind else {
        return false;
    };
    let [head, name, tail @ ..] = forms.as_slice() else {
        return false;
    };
    if !matches!(head.kind, Kind::Symbol(_)) {
        return false;
    }
    let scalar_metadata = |form: &Form| {
        matches!(&form.kind, Kind::Map(items) if items.iter().all(|item| matches!(
            item.kind,
            Kind::Keyword(_) | Kind::Bool(_) | Kind::Nil | Kind::String(_) |
            Kind::Utf16String(_) | Kind::Number | Kind::Character(_)
        )))
    };
    // ns evaluates its metadata map before importing Vars. Simple metadata
    // like ^:no-doc or a literal docstring cannot change name resolution.
    let mut name = name;
    while let Kind::Metadata(meta, target) = &name.kind {
        if !scalar_metadata(meta) {
            return false;
        }
        name = target;
    }
    strip_first(tail, Form::is_string)
        .first()
        .filter(|form| form.map().is_some())
        .is_none_or(scalar_metadata)
}

fn inert_body_metadata(form: &Form) -> bool {
    let Kind::Map(fields) = &form.kind else {
        return false;
    };
    fields.as_chunks::<2>().0.iter().all(|[key, value]| {
        inert_metadata_value(key, false)
            && (inert_metadata_value(value, false)
                || key.keyword() == Some(":tag") && matches!(value.kind, Kind::Symbol(_)))
    })
}

fn inert_metadata_value(form: &Form, quoted: bool) -> bool {
    match &form.kind {
        Kind::Keyword(_)
        | Kind::Bool(_)
        | Kind::Nil
        | Kind::String(_)
        | Kind::Utf16String(_)
        | Kind::Number
        | Kind::SymbolicNumber(_)
        | Kind::Character(_)
        | Kind::Regex { .. } => true,
        Kind::Symbol(_) => quoted,
        Kind::Quote(value) => inert_metadata_value(value, true),
        Kind::List(values) if quoted => {
            values.iter().all(|value| inert_metadata_value(value, true))
        }
        Kind::Map(values) | Kind::Vector(values) | Kind::Set(values) => values
            .iter()
            .all(|value| inert_metadata_value(value, quoted)),
        // A data reader can run inside quote. Other prefixes also need
        // context to distinguish inert data from an evaluated expression.
        _ => false,
    }
}

fn referral_mutator(name: &str) -> bool {
    matches!(
        name,
        "alias"
            | "require"
            | "use"
            | "refer"
            | "refer-clojure"
            | "ns-unmap"
            | "ns-unalias"
            | "intern"
            | "with-redefs-fn"
            | "alter-var-root"
    )
}

fn namespace_sensitive_value(name: &str) -> bool {
    let name = name.rsplit('/').next().unwrap_or(name);
    referral_mutator(name)
        || matches!(
            name,
            "*ns*"
                | "create-ns"
                | "remove-ns"
                | "in-ns"
                | "eval"
                | "load"
                | "load-file"
                | "load-string"
        )
}

fn unknown_core_imports(clause: &Form) -> bool {
    let Kind::List(items) = &clause.without_metadata().kind else {
        return true;
    };
    let Some((head, specs)) = items.split_first() else {
        return true;
    };
    match head.keyword() {
        Some(":use" | ":use-macros" | ":refer" | ":refer-clojure") => true,
        Some(":require" | ":require-macros") => specs.iter().any(|spec| {
            spec.vector()
                .and_then(<[_]>::split_first)
                .is_some_and(|(_, options)| {
                    options.as_chunks::<2>().0.iter().any(|[key, value]| {
                        matches!(key.keyword(), Some(":refer" | ":refer-macros"))
                            && value.vector().is_none()
                    })
                })
        }),
        _ => false,
    }
}

#[derive(Default)]
struct WrittenNames<'a> {
    bare_is_visible: bool,
    core_exclusions: Option<CoreExclusions<'a>>,
    mutates_namespaces: bool,
    possibly_bound: BTreeSet<&'a str>,
    local_functions: LocalFunctions<'a>,
}

impl<'a> WrittenNames<'a> {
    fn collect_namespace(&mut self, form: &'a Form) -> bool {
        let Some(exclusions) = self.core_exclusions.take() else {
            return self.collect(form);
        };
        // Exclusions filter bare core names; they do not bind them or create aliases.
        let known = match &form.kind {
            Kind::List(items) => items
                .iter()
                .skip(1)
                .all(|item| std::ptr::eq(item, exclusions.clause) || self.collect(item)),
            _ => false,
        };
        self.core_exclusions = Some(exclusions);
        known
    }

    fn observe_metadata(&mut self, mut form: &'a Form) -> &'a Form {
        while let Kind::Metadata(meta, target) = &form.kind {
            // Metadata on a definition can run code that changes referrals.
            if (self.core_exclusions.is_some() && self.bare_is_visible
                || !self.local_functions.is_empty())
                && !inert_body_metadata(meta)
            {
                self.local_functions.clear();
                if self.core_exclusions.is_some() {
                    self.bare_is_visible = false;
                }
            }
            form = target;
        }
        form
    }

    // Every ordinary lexical binding, definition, alias and explicit refer
    // writes its name outside call-head position. Treat those names as
    // ambiguous throughout the file, even if they occur in unrelated scopes.
    // The basename also covers :keys destructuring and imported class names.
    fn collect(&mut self, form: &'a Form) -> bool {
        let form = self.observe_metadata(form);
        match &form.kind {
            Kind::Symbol(name) | Kind::Keyword(name) => {
                if (self.core_exclusions.is_some() && self.bare_is_visible
                    || !self.local_functions.is_empty())
                    && matches!(form.kind, Kind::Symbol(_))
                    && namespace_sensitive_value(name)
                {
                    // A Var passed as a value can be invoked indirectly (e.g. apply).
                    self.local_functions.clear();
                    if self.core_exclusions.is_some() {
                        self.bare_is_visible = false;
                    }
                }
                self.record_name(name, form.span.start.offset);
                if let Some(last) = name.trim_start_matches(':').rsplit(['/', '.']).next() {
                    self.record_name(last, form.span.start.offset);
                }
                true
            }
            Kind::List(items) => self.collect_call(items),
            Kind::AnonymousFunction(f) => self.collect_call(&f.body),
            Kind::Map(items) | Kind::AutoNamespacedMap { entries: items, .. } => {
                self.collect_map(items)
            }
            Kind::Vector(items) | Kind::Set(items) => items.iter().all(|item| self.collect(item)),
            Kind::Quote(form)
            | Kind::SyntaxQuote(form)
            | Kind::Unquote { form, .. }
            | Kind::Conditional { form, .. } => self.collect(form),
            Kind::Tagged(tag, value) => self.collect(tag) && self.collect(value),
            _ => true,
        }
    }

    fn record_name(&mut self, name: &'a str, offset: usize) {
        self.possibly_bound.insert(name);
        self.local_functions.written(name, offset);
    }

    fn collect_map(&mut self, items: &'a [Form]) -> bool {
        items.as_chunks::<2>().0.iter().all(|[key, value]| {
            if !self.collect(key) {
                return false;
            }
            if let Some(key) = key.keyword()
                && key.rsplit([':', '/']).next().is_some_and(|name| {
                    ["keys", "strs", "syms"]
                        .iter()
                        .any(|prefix| name.starts_with(prefix))
                })
                && let Kind::List(symbols) = &self.observe_metadata(value).kind
            {
                return symbols.iter().all(|form| self.collect(form));
            }
            self.collect(value)
        })
    }

    fn collect_call(&mut self, forms: &'a [Form]) -> bool {
        let Some((head, args)) = forms.split_first() else {
            return true;
        };
        let head = self.observe_metadata(head);
        if let Some(head) = head.symbol() {
            match head.rsplit('/').next().unwrap_or(head) {
                name if referral_mutator(name) => return false,
                "create-ns" | "remove-ns" => self.mutates_namespaces = true,
                // letfn writes local names in list heads, not ordinary binder positions.
                "letfn" | "letfn*" => self.local_functions.clear(),
                _ => {}
            }
            // In particular, single_namespace cannot recognize a renamed qualifier.
            if (self.core_exclusions.is_some() && self.bare_is_visible
                || !self.local_functions.is_empty())
                && namespace_sensitive_value(head)
            {
                self.local_functions.clear();
                if self.core_exclusions.is_some() {
                    self.bare_is_visible = false;
                }
            }
        } else if !self.collect(head) {
            return false;
        }
        // The walk leaves with-redefs opaque. Still collect its binding names,
        // but a scoped redefinition need not silence unrelated forms.
        args.iter().all(|form| self.collect(form))
    }

    fn core_name<'head>(&self, spelling: &'head str) -> Option<&'head str> {
        if self.possibly_bound.contains(spelling) {
            return None;
        }
        if let Some(name) = spelling.strip_prefix(CORE) {
            return (!self.possibly_bound.contains("clojure.core")).then_some(name);
        }
        (self.bare_is_visible
            && !spelling.contains('/')
            && self
                .core_exclusions
                .as_ref()
                .is_none_or(|exclusions| !exclusions.names.contains(spelling)))
        .then_some(spelling)
    }
}

struct Walk<'a, 'report> {
    names: WrittenNames<'a>,
    tests: TestImports<'a>,
    imports: CallImports<'a>,
    config: &'report Config,
    evidence: Option<&'report JvmFunctionEvidence>,
    legacy_functions: bool,
    stock_core_calls: bool,
    protocols: Option<LocalProtocols<'a>>,
    single_key_in: Option<Level>,
    reduce_without_init: Option<Level>,
    allow_lexical_call_proof: bool,
    findings: &'report mut Vec<Finding>,
}

impl Walk<'_, '_> {
    fn visit_all(&mut self, forms: &[Form]) {
        for form in forms {
            self.visit(form);
        }
    }

    fn visit_without_lexical_call_proof(&mut self, forms: &[Form]) {
        let local = std::mem::replace(&mut self.allow_lexical_call_proof, false);
        self.visit_all(forms);
        self.allow_lexical_call_proof = local;
    }

    fn visit(&mut self, form: &Form) {
        let form = form.without_metadata();
        match &form.kind {
            Kind::List(items) => self.visit_call(items, form.span),
            Kind::AnonymousFunction(f) => {
                // The implicit call starts at the '(' after the reader '#'.
                let mut span = form.span;
                span.start = Position::new(
                    span.start.offset + 1,
                    span.start.line(),
                    span.start.column() + 1,
                );
                self.visit_call(&f.body, span);
            }
            Kind::Vector(items)
            | Kind::Map(items)
            | Kind::Set(items)
            | Kind::AutoNamespacedMap { entries: items, .. } => self.visit_all(items),
            _ => {}
        }
    }

    fn visit_call(&mut self, forms: &[Form], span: Span) {
        let Some((head, args)) = forms.split_first() else {
            return;
        };
        let Some(spelling) = head.symbol() else {
            // A literal keyword is an IFn, not a macro.
            if head.keyword().is_some() {
                self.visit_all(args);
            }
            return;
        };
        if self.protocols.as_ref().is_some_and(|p| p.shadows(spelling)) {
            // A defprotocol interns method Vars, unlike a reify method head.
            // A formerly stock outer form may no longer evaluate its operands.
            let protocols = self.protocols.take();
            self.visit_call(forms, span);
            self.protocols = protocols;
            return;
        }
        // JVM special forms cannot be shadowed by a local or a referred var.
        match (spelling, args) {
            ("do", _) | ("if", [_, _] | [_, _, _]) | ("throw", [_]) => {
                self.visit_all(args);
                return;
            }
            ("def", [name, init]) if name.symbol().is_some() => return self.visit(init),
            ("def", [name, doc, init]) if name.symbol().is_some() && doc.is_string() => {
                return self.visit(init);
            }
            ("let*" | "loop*", _) => return self.visit_bindings(args),
            ("fn*", _) => return self.visit_fn(args),
            _ => {}
        }
        if let Some(test) = self.tests.resolve(spelling) {
            self.visit_test(test, args);
            return;
        }
        // Do not inspect argument data under unknown macros.
        match (self.names.core_name(spelling), args) {
            (Some("get-in"), [_, path] | [_, path, _]) => self.path(path, "get"),
            (Some("assoc-in"), [_, path, _]) => self.path(path, "assoc"),
            (Some("update-in"), [_, path, _, ..]) => self.path(path, "update"),
            (Some("reduce"), [_, _]) => return self.report_reduce(span),
            (Some("->"), [_, steps @ ..]) => {
                if let Some(last) = steps.last() {
                    self.final_reduce_step(last);
                }
                self.threaded_single_key_path(steps);
                return;
            }
            (Some("->>"), [_, .., last]) => {
                self.final_reduce_step(last);
                if self.allow_lexical_call_proof
                    && let [seed, step] = args
                    && let Some(explicit_args) = self
                        .names
                        .local_functions
                        .threaded_args(step, span.start.offset)
                {
                    // This proof is deliberately only for single-key-in.
                    let reduce = self.reduce_without_init.take();
                    self.visit_all(explicit_args);
                    self.visit(seed);
                    self.reduce_without_init = reduce;
                }
                return;
            }
            (Some("cond"), _) if self.stock_core_calls && self.allow_lexical_call_proof => {
                if self.reduce_without_init.is_some()
                    && let (_, []) = args.as_chunks::<2>()
                {
                    // Both tests and the matching results are expression
                    // positions. This expansion is only for the reduce rule.
                    let single_key_in = self.single_key_in.take();
                    self.visit_all(args);
                    self.single_key_in = single_key_in;
                }
                return;
            }
            (Some("reify"), _)
                if self.allow_lexical_call_proof
                    && self.reduce_without_init.is_some()
                    && matches!(head.kind, Kind::Symbol(_)) =>
            {
                self.visit_reify(args, span);
                return;
            }
            (Some("case"), _) => {
                for expression in case_expressions(args) {
                    self.visit(expression);
                }
                return;
            }
            (Some("let" | "loop"), _) => return self.visit_bindings(args),
            (Some("with-redefs"), [bindings, body @ ..]) => {
                if self.legacy_functions
                    && self.imports.functions_in_scope
                    && let Some(bindings) = bindings.vector()
                    && self.imports.external_redefs(bindings, self.config)
                {
                    self.visit_without_lexical_call_proof(body);
                }
                return;
            }
            (Some("when-let"), [bindings, body @ ..]) => {
                if let Some([binding, init]) = bindings.vector()
                    && (binding
                        .symbol()
                        .is_some_and(|name| name != "&" && (name == "/" || !name.contains('/')))
                        || binding.vector().is_some()
                        || binding.map().is_some())
                {
                    // Visit only the test and conditional body, not the binding pattern.
                    self.visit(init);
                    self.visit_all(body);
                }
                return;
            }
            (Some("fn"), _) => return self.visit_fn(args),
            (Some("defn" | "defn-"), [name, tail @ ..]) if name.symbol().is_some() => {
                let tail = strip_first(tail, Form::is_string);
                return self.visit_fn(strip_first(tail, |form| form.map().is_some()));
            }
            (Some("apply"), [_, _, ..])
            | (Some("with-meta"), [_, _])
            | (Some("when" | "when-not"), [_, ..])
            | (Some("if-not"), [_, _] | [_, _, _])
            | (Some("and" | "or"), _) => {}
            _ => {
                if self.source_function(head, args.len()) {
                    self.visit_source_arguments(args);
                    return;
                }
                if let Some(body) = self
                    .imports
                    .body_after(spelling, self.config, self.legacy_functions)
                    .and_then(|offset| args.get(offset..))
                {
                    // A modeled external macro does not prove local lexical bindings.
                    self.visit_without_lexical_call_proof(body);
                }
                return;
            }
        }
        self.visit_all(args);
    }

    fn visit_reify(&mut self, args: &[Form], span: Span) {
        let Some(protocols) = &self.protocols else {
            return;
        };
        let Some(bodies) = protocols.method_bodies(args, span.start.offset) else {
            return;
        };
        // Open only the written method expressions, not names, parameters
        // or nested opaque forms. Do not extend any other lint rule here.
        for form in bodies.into_iter().flatten() {
            if let Kind::List(items) = &form.kind
                && let [head, _, _] = items.as_slice()
                && let Kind::Symbol(spelling) = &head.kind
                && !self.protocols.as_ref().is_some_and(|p| p.shadows(spelling))
                && self.names.core_name(spelling) == Some("reduce")
            {
                self.report_reduce(form.span);
            }
        }
    }

    fn visit_test(&mut self, test: TestForm, args: &[Form]) {
        match (test, args) {
            (TestForm::DefTest, [name, body @ ..]) if name.symbol().is_some() => {
                self.visit_all(body)
            }
            (TestForm::Testing, [_, body @ ..]) => self.visit_all(body),
            (TestForm::Is, [assertion] | [assertion, _]) => {
                // is dispatches on the assertion head. Do not treat other
                // forms or custom assertions as ordinary expression lists.
                if let Kind::List(items) = &assertion.without_metadata().kind
                    && let Some((head, operands)) = items.split_first()
                {
                    match (
                        head.symbol().and_then(|name| self.names.core_name(name)),
                        operands,
                    ) {
                        (Some("nil?"), [value]) => self.visit(value),
                        (Some("="), [_, _])
                            if self.legacy_functions && self.imports.functions_in_scope =>
                        {
                            self.visit_all(operands);
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    fn visit_bindings(&mut self, forms: &[Form]) {
        if let Some((bindings, body)) = forms.split_first()
            && let Some(bindings) = bindings.vector()
            && let (pairs, []) = bindings.as_chunks::<2>()
        {
            for [_, init] in pairs {
                self.visit(init);
            }
            self.visit_all(body);
        }
    }

    fn visit_fn(&mut self, forms: &[Form]) {
        function_bodies(forms, |body| self.visit_all(body));
    }

    fn source_function(&self, head: &Form, arity: usize) -> bool {
        let Some(evidence) = self.evidence else {
            return false;
        };
        if !self.allow_lexical_call_proof {
            return false;
        }
        let Kind::Symbol(spelling) = &head.kind else {
            return false;
        };
        // A bare -> step is recorded as a written name by the manual-model
        // guard. Here we separately reject overt Var access and namespace
        // effects and never enter with-redefs or modeled macro bodies.
        let Some((namespace, name)) = self.imports.static_call(spelling) else {
            return false;
        };
        self.config.is_function_call(namespace, name)
            && evidence.arity_in(namespace, name) == Some(arity)
    }

    fn visit_source_arguments(&mut self, args: &[Form]) {
        // Do not change any other rule through the newly proved call.
        let reduce = self.reduce_without_init.take();
        self.visit_all(args);
        self.reduce_without_init = reduce;
    }

    fn threaded_single_key_path(&mut self, steps: &[Form]) {
        if self.single_key_in.is_none() {
            return;
        }
        for step in steps.iter().rev() {
            // A bare symbol step becomes a call with the single threaded argument.
            if self.source_function(step, 1) {
                continue;
            }
            let Kind::List(items) = &step.without_metadata().kind else {
                return;
            };
            let Some((head, args)) = items.split_first() else {
                return;
            };
            match (
                head.symbol().and_then(|name| self.names.core_name(name)),
                args,
            ) {
                // Thread-first injects the previous result as the first operand.
                // A proven stock assoc evaluates that operand; a macro might not.
                (Some("assoc"), [_, _]) => continue,
                (Some("get-in"), [path] | [path, _]) => self.path(path, "get"),
                (Some("assoc-in"), [path, _]) => self.path(path, "assoc"),
                (Some("update-in"), [path, _, ..]) => self.path(path, "update"),
                _ if matches!(step.kind, Kind::List(_))
                    && self.source_function(head, args.len() + 1) =>
                {
                    // The preceding result is an argument to this exact JVM call.
                    // Its written arguments are expressions, too. Never search
                    // across an unknown outer step.
                    self.visit_source_arguments(args);
                    continue;
                }
                _ => {}
            }
            return;
        }
    }

    fn final_reduce_step(&mut self, form: &Form) {
        // A final step gets exactly one operand from either threading macro.
        // Earlier steps might become data to a subsequent macro.
        let form = form.without_metadata();
        if let Kind::List(items) = &form.kind
            && let [head, _] = items.as_slice()
            && head.symbol().and_then(|name| self.names.core_name(name)) == Some("reduce")
        {
            self.report_reduce(form.span);
        }
    }

    fn report_reduce(&mut self, span: Span) {
        if let Some(level) = self.reduce_without_init {
            self.findings.push(Finding {
                code: Code::ReduceWithoutInit,
                level,
                span,
                message: "Reduce called without an explicit initial value".into(),
            });
        }
    }

    fn path(&mut self, path: &Form, replacement: &str) {
        // A computed/quoted/metadata-bearing path is outside this rule.
        if let Some(level) = self.single_key_in
            && matches!(&path.kind, Kind::Vector(items) if items.len() == 1)
        {
            self.findings.push(Finding {
                code: Code::SingleKeyIn,
                level,
                span: path.span,
                message: format!("Consider clojure.core/{replacement} for a one-key path"),
            });
        }
    }
}
