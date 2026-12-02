//! Built-in call rules in known JVM expression positions. No macro expansion.

mod macro_imports;
mod test_imports;

use std::collections::BTreeSet;

use parenox_frontend::reader::{Form, Kind, Span};

use crate::config::RuleLevels;
use crate::namespace_declaration::{leading_namespace, single_namespace};
use crate::{Code, Config, Finding, Level, case_expressions, function_bodies, strip_first};
use macro_imports::CallImports;
use test_imports::{TestForm, TestImports};

const CORE: &str = "clojure.core/";

pub(super) fn check(
    forms: &[Form],
    rules: RuleLevels<'_>,
    config: &Config,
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
    let mut names = WrittenNames {
        bare_is_visible: !clauses.iter().any(unknown_core_imports),
        ..WrittenNames::default()
    };
    if !body.iter().all(|form| names.collect(form)) {
        return;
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
    if !names.collect(&forms[0]) {
        return;
    }
    let before = findings.len();
    Walk {
        names,
        tests,
        imports,
        config,
        single_key_in,
        reduce_without_init,
        findings,
    }
    .visit_all(body);
    if findings.len() != before {
        findings.sort_by_key(|finding| finding.span.start.offset);
    }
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
    mutates_namespaces: bool,
    possibly_bound: BTreeSet<&'a str>,
}

impl<'a> WrittenNames<'a> {
    // Every ordinary lexical binding, definition, alias and explicit refer
    // writes its name outside call-head position. Treat those names as
    // ambiguous throughout the file, even if they occur in unrelated scopes.
    // The basename also covers :keys destructuring and imported class names.
    fn collect(&mut self, form: &'a Form) -> bool {
        match &form.without_metadata().kind {
            Kind::Symbol(name) | Kind::Keyword(name) => {
                self.possibly_bound.insert(name);
                if let Some(last) = name.trim_start_matches(':').rsplit(['/', '.']).next() {
                    self.possibly_bound.insert(last);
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
                && let Kind::List(symbols) = &value.without_metadata().kind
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
        if let Some(head) = head.symbol() {
            match head.rsplit('/').next().unwrap_or(head) {
                "alias" | "require" | "use" | "refer" | "refer-clojure" | "ns-unmap"
                | "ns-unalias" | "intern" | "with-redefs-fn" | "alter-var-root" => return false,
                "create-ns" | "remove-ns" => self.mutates_namespaces = true,
                _ => {}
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
        (self.bare_is_visible && !spelling.contains('/')).then_some(spelling)
    }
}

struct Walk<'a, 'report> {
    names: WrittenNames<'a>,
    tests: TestImports<'a>,
    imports: CallImports<'a>,
    config: &'report Config,
    single_key_in: Option<Level>,
    reduce_without_init: Option<Level>,
    findings: &'report mut Vec<Finding>,
}

impl Walk<'_, '_> {
    fn visit_all(&mut self, forms: &[Form]) {
        for form in forms {
            self.visit(form);
        }
    }

    fn visit(&mut self, form: &Form) {
        let form = form.without_metadata();
        match &form.kind {
            Kind::List(items) => self.visit_call(items, form.span),
            Kind::AnonymousFunction(f) => {
                // The implicit call starts at the '(' after the reader '#'.
                let mut span = form.span;
                span.start.offset += 1;
                span.start.column += 1;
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
            (Some("->>"), [_, .., last]) => return self.final_reduce_step(last),
            (Some("case"), _) => {
                for expression in case_expressions(args) {
                    self.visit(expression);
                }
                return;
            }
            (Some("let" | "loop"), _) => return self.visit_bindings(args),
            (Some("with-redefs"), [bindings, body @ ..]) => {
                if self.imports.functions_in_scope
                    && let Some(bindings) = bindings.vector()
                    && self.imports.external_redefs(bindings, self.config)
                {
                    self.visit_all(body);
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
                if let Some(body) = self
                    .imports
                    .body_after(spelling, self.config)
                    .and_then(|offset| args.get(offset..))
                {
                    self.visit_all(body);
                }
                return;
            }
        }
        self.visit_all(args);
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
                        (Some("="), [_, _]) if self.imports.functions_in_scope => {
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

    fn threaded_single_key_path(&mut self, steps: &[Form]) {
        if self.single_key_in.is_none() {
            return;
        }
        for step in steps.iter().rev() {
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
