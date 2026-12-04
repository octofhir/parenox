//! Static operand checks for standard clojure.test assertions.
use std::collections::BTreeSet;

use super::{
    Declarations, DeclaredValue, Globals, Model,
    declarations::{static_namespace_prelude, symbols_match},
    require::known_core_var,
    source_exports::{BodyInputChanges, SourceReads},
    test_templates,
};
use crate::Diagnostic;
use crate::checker::{
    Checker, Env, Value,
    calls::{CORE_INSTANCE, call_returns, is_modeled_call, scalar_predicate_type},
    exceptions::{THROWN_WITH_MSG, Throws},
};
use crate::core_names::{CoreBinding, core_binding};
use crate::reader::{Form, Kind, Span};
use crate::types::Type;

// Vars called by ordinary or chunked traversal in the pinned doseq expansion.
const DOSEQ_VARS: &[&str] = &[
    "doseq",
    "destructure",
    "let",
    "loop",
    "when",
    "when-let",
    "seq",
    "next",
    "first",
    "chunked-seq?",
    "chunk-first",
    "chunk-rest",
    "count",
];

struct TestBody {
    covered: bool,
    reaches_next: bool,
}

impl TestBody {
    fn continuing(covered: bool) -> Self {
        Self {
            covered,
            reaches_next: true,
        }
    }
}

impl Globals {
    pub(crate) fn standard_test_macros(&self) -> bool {
        !self.project_namespaces.contains("clojure.test")
            && [
                "deftest",
                "deftest-",
                "is",
                "testing",
                "are",
                "*load-tests*",
            ]
            .into_iter()
            .all(|name| !self.has_root_write("clojure.test", name))
    }

    pub(crate) fn standard_test_assertion_helpers(&self) -> bool {
        ["try-expr", "assert-expr", "do-report", "report"]
            .into_iter()
            .all(|name| !self.has_root_write("clojure.test", name))
            && ["let", "list", "apply", "cons"]
                .into_iter()
                .all(|name| !self.has_root_write("clojure.core", name))
    }
}

pub(crate) struct CheckedTestBodies {
    offsets: BTreeSet<usize>,
    diagnostics: Vec<Diagnostic>,
    published_sources: SourceReads,
}

impl CheckedTestBodies {
    pub(crate) fn new(
        declarations: &Declarations,
        forms: &[Form],
        model: &Model,
        globals: &mut Globals,
        source: &str,
    ) -> Self {
        let ((offsets, diagnostics), published_sources) = globals.record_source_reads(|globals| {
            declarations.check_test_bodies(forms, model, globals, source)
        });
        Self {
            offsets,
            diagnostics,
            published_sources,
        }
    }

    pub(crate) fn invalidated_by(&self, changes: &BodyInputChanges) -> bool {
        changes.invalidates(&self.published_sources)
    }

    pub(crate) fn covers(&self, offset: usize) -> bool {
        self.offsets.contains(&offset)
    }

    pub(crate) fn append_diagnostics(&self, report: &mut Vec<Diagnostic>) {
        let reference_findings = report.len();
        for finding in &self.diagnostics {
            if !report[..reference_findings]
                .iter()
                .any(|prior| prior.code == finding.code && prior.span == finding.span)
            {
                report.push(finding.clone());
            }
        }
    }
}

impl Declarations {
    pub(crate) fn has_test_declarations(&self) -> bool {
        !self.test_forms.is_empty()
    }

    fn check_test_bodies(
        &self,
        forms: &[Form],
        model: &Model,
        globals: &Globals,
        source: &str,
    ) -> (BTreeSet<usize>, Vec<Diagnostic>) {
        let mut checked = BTreeSet::new();
        let mut diagnostics = Vec::new();
        if !forms.first().is_some_and(static_namespace_prelude)
            || self.all_refers.iter().any(|name| name != "clojure.test")
        {
            return (checked, diagnostics);
        }
        let shadowed = self.top_level_names(forms);
        let mut test_names = BTreeSet::new();
        let mut repeated = BTreeSet::new();
        for &index in &self.test_forms {
            let Kind::List(items) = &forms[index].without_metadata().kind else {
                continue;
            };
            if let Some(name) = items.get(1).and_then(Form::symbol)
                && !test_names.insert(name)
            {
                repeated.insert(name);
            }
        }
        let opaque_scope = forms.iter().enumerate().find_map(|(index, form)| {
            (self.test_forms.binary_search(&index).is_err()
                && !symbols_match(form, &mut |name| {
                    !matches!(
                        self.names.resolve_parts(name),
                        (
                            "clojure.core",
                            "alias"
                                | "ns-unalias"
                                | "refer"
                                | "ns-unmap"
                                | "in-ns"
                                | "require"
                                | "use"
                                | "load"
                                | "load-file"
                                | "eval"
                                | "intern"
                                | "alter-var-root"
                        )
                    )
                }))
            .then_some(form.span.start.offset)
        });
        for (form, name, body) in self.test_declarations(forms) {
            let Kind::List(items) = &form.kind else {
                continue;
            };
            let head = &items[0];
            let Kind::Symbol(symbol) = &name.kind else {
                continue;
            };
            if symbol.contains('/')
                || opaque_scope.is_some_and(|offset| offset < form.span.start.offset)
                || repeated.contains(symbol.as_str())
                || self.forward_vars.contains_key(symbol)
                || self.names.refers.contains_key(symbol)
                || self.names.imports.contains_key(symbol)
                || self.source_declarations(forms, symbol).next().is_some()
                || model
                    .declared_value(symbol, globals, form.span.start.offset)
                    .is_some()
                || known_core_var(symbol)
                || is_modeled_call(&format!("clojure.core/{symbol}"))
                || matches!(
                    symbol.as_str(),
                    "declare"
                        | "defmacro"
                        | "defonce"
                        | "defmulti"
                        | "defmethod"
                        | "defrecord"
                        | "deftype"
                        | "definterface"
                        | "defprotocol"
                        | "extend"
                        | "extend-type"
                        | "extend-protocol"
                        | "comment"
                )
                || trusted_name(model, &shadowed, head) != Some(("clojure.test", "deftest"))
            {
                continue;
            }
            let mut checker = Checker::new(model, globals, source);
            let env = Env::new();
            let covered = checker.check_assertions(body, &env, &shadowed).covered
                && !checker.has_unproven_expectation
                && !checker.diagnostics.iter().any(|item| {
                    item.code.starts_with("PNX9")
                        && !(item.code == "PNX9001"
                            && item
                                .contract
                                .as_ref()
                                .is_some_and(|origin| origin.name == THROWN_WITH_MSG))
                });
            if covered {
                checked.insert(head.span.start.offset);
            }
            diagnostics.extend(
                checker
                    .diagnostics
                    .into_iter()
                    .filter(|item| covered || matches!(item.code.as_str(), "PNX2322" | "PNX2801")),
            );
        }
        (checked, diagnostics)
    }
}

impl Checker<'_> {
    fn check_assertions(
        &mut self,
        body: &[Form],
        env: &Env,
        shadowed: &BTreeSet<&str>,
    ) -> TestBody {
        let mut result = TestBody {
            covered: !body.is_empty(),
            reaches_next: true,
        };
        for form in body {
            let statement = self.inspect_path(result.reaches_next, |checker| {
                checker.check_test_statement(form, env, shadowed)
            });
            result.covered &= statement.covered;
            result.reaches_next &= statement.reaches_next;
        }
        result
    }

    fn check_test_statement(
        &mut self,
        form: &Form,
        env: &Env,
        shadowed: &BTreeSet<&str>,
    ) -> TestBody {
        let unsupported = TestBody::continuing(false);
        let Kind::List(items) = &form.kind else {
            return unsupported;
        };
        let Some((head, operands)) = items.split_first() else {
            return unsupported;
        };
        match head.symbol() {
            Some("do") if operands.is_empty() => {
                return TestBody {
                    covered: true,
                    reaches_next: true,
                };
            }
            Some("do") => return self.check_assertions(operands, env, shadowed),
            Some("if") => {
                if let [condition, consequent, alternative @ ..] = operands
                    && alternative.len() <= 1
                {
                    return self.check_test_condition(
                        condition,
                        std::slice::from_ref(consequent),
                        alternative,
                        env,
                        shadowed,
                    );
                }
                return unsupported;
            }
            _ => {}
        }
        if head.symbol().is_some_and(|name| env.contains_key(name)) {
            return unsupported;
        }
        let [operand, rest @ ..] = operands else {
            return self
                .check_test_setup(form, head, env)
                .unwrap_or(unsupported);
        };
        match trusted_name(self.model, shadowed, head) {
            Some(("clojure.core", macro_name @ ("when" | "when-not")))
                if self.standard_core_name(head, env).is_some()
                    && !self.globals.has_root_write("clojure.core", macro_name) =>
            {
                let (when_true, when_false) = if macro_name == "when" {
                    (rest, &[][..])
                } else {
                    (&[][..], rest)
                };
                self.check_test_condition(operand, when_true, when_false, env, shadowed)
            }
            Some((
                "clojure.core",
                macro_name @ ("if-let" | "when-let" | "if-some" | "when-some"),
            )) if !self.globals.has_root_write("clojure.core", macro_name)
                && !self.globals.has_root_write("clojure.core", "destructure")
                && let Some(operator) = self.standard_core_name(head, env) =>
            {
                let mut covered = true;
                let branches = self.check_binding_conditional_paths(
                    items,
                    form.span,
                    env,
                    &operator,
                    |checker, scope, body, _| {
                        checker.check_test_branch(body, scope, shadowed, &mut covered)
                    },
                );
                TestBody {
                    covered,
                    reaches_next: branches.iter().any(|value| !value.stops_evaluation()),
                }
            }
            Some(("clojure.test", "testing")) if operand.is_string() => {
                self.check_assertions(rest, env, shadowed)
            }
            Some(("clojure.test", "is"))
                if rest.is_empty() || matches!(rest, [message] if message.is_string()) =>
            {
                self.check_assertion(operand, env, shadowed)
            }
            Some(("clojure.test", "are")) => self.check_assertion_rows(&items[1..], env, shadowed),
            Some(("clojure.core", "let"))
                if self.standard_core_name(head, env).is_some()
                    && !self.globals.has_root_write("clojure.core", "let")
                    && !self.globals.has_root_write("clojure.core", "destructure") =>
            {
                let mut covered = false;
                let value =
                    self.check_let_body(items, form.span, env, false, |checker, body, env| {
                        checker.check_scoped_test_body(body, env, shadowed, &mut covered)
                    });
                TestBody {
                    covered,
                    reaches_next: !value.stops_evaluation(),
                }
            }
            Some(("clojure.core", "letfn"))
                if self.standard_core_name(head, env).is_some()
                    && !self.globals.has_root_write("clojure.core", "letfn")
                    && !self.globals.has_root_write("clojure.core", "fn") =>
            {
                let mut covered = false;
                let value =
                    self.check_letfn_body(&items[1..], form.span, env, |checker, body, env| {
                        checker.check_scoped_test_body(body, env, shadowed, &mut covered)
                    });
                TestBody {
                    covered,
                    reaches_next: !value.stops_evaluation(),
                }
            }
            Some(("clojure.core", "doseq"))
                if self.standard_core_name(head, env).is_some()
                    && DOSEQ_VARS
                        .iter()
                        .all(|name| !self.globals.has_root_write("clojure.core", name)) =>
            {
                let mut covered = false;
                let value = self.check_doseq_body(
                    &items[1..],
                    form.span,
                    env,
                    false,
                    |checker, body, env, _| {
                        checker.check_scoped_test_body(body, env, shadowed, &mut covered)
                    },
                );
                TestBody {
                    covered,
                    reaches_next: !value.stops_evaluation(),
                }
            }
            _ => self
                .check_test_setup(form, head, env)
                .unwrap_or(unsupported),
        }
    }

    fn check_test_condition(
        &mut self,
        condition: &Form,
        when_true: &[Form],
        when_false: &[Form],
        env: &Env,
        shadowed: &BTreeSet<&str>,
    ) -> TestBody {
        let mut covered = true;
        let branches = self.check_if_paths(condition, env, true, |checker, scope, truth| {
            let body = if truth { when_true } else { when_false };
            checker.check_test_branch(body, scope, shadowed, &mut covered)
        });
        TestBody {
            covered,
            reaches_next: branches.iter().any(|value| !value.stops_evaluation()),
        }
    }

    fn check_test_branch(
        &mut self,
        body: &[Form],
        env: &Env,
        shadowed: &BTreeSet<&str>,
        covered: &mut bool,
    ) -> Value {
        if body.is_empty() {
            return Value::new(Type::Nil);
        }
        let mut branch_covered = false;
        let value = self.check_scoped_test_body(body, env, shadowed, &mut branch_covered);
        *covered &= branch_covered;
        value
    }

    fn check_test_setup(&mut self, form: &Form, head: &Form, env: &Env) -> Option<TestBody> {
        let name = head.symbol()?;
        let Some(DeclaredValue::Function(contract)) =
            self.model
                .declared_value(name, self.globals, head.span.start.offset)
        else {
            return None;
        };
        let (namespace, local) = contract.origin.name.split_once('/')?;
        if (namespace != self.model.namespace() && !self.model.names.loads_library(namespace))
            || self.globals.has_root_write(namespace, local)
            || (namespace == "clojure.test"
                && matches!(local, "deftest" | "deftest-" | "is" | "testing" | "are"))
        {
            return None;
        }
        let value = self.infer(form, env);
        Some(TestBody {
            covered: value.is_rejected() || !value.known.contains_unknown(),
            reaches_next: !value.stops_evaluation(),
        })
    }

    fn check_scoped_test_body(
        &mut self,
        body: &[Form],
        env: &Env,
        shadowed: &BTreeSet<&str>,
        covered: &mut bool,
    ) -> Value {
        let body = self.check_assertions(body, env, shadowed);
        *covered = body.covered;
        Value::new(if body.reaches_next {
            Type::Nil
        } else {
            Type::Never
        })
    }

    fn check_assertion(&mut self, form: &Form, env: &Env, shadowed: &BTreeSet<&str>) -> TestBody {
        let unsupported = TestBody::continuing(false);
        let items = match &form.kind {
            Kind::Nil
            | Kind::Bool(_)
            | Kind::Number
            | Kind::SymbolicNumber(_)
            | Kind::Character(_)
            | Kind::String(_)
            | Kind::Utf16String(_) => return TestBody::continuing(true),
            Kind::Keyword(key) => {
                return TestBody::continuing(
                    !key.starts_with("::") || self.model.validation_key(key).is_some(),
                );
            }
            Kind::Map(_) | Kind::Set(_) => return self.check_test_expression(form, env),
            Kind::Symbol(name) if env.contains_key(name) => {
                return self.check_test_expression(form, env);
            }
            Kind::List(items) => items,
            _ => return unsupported,
        };
        let Some((head, args)) = items.split_first() else {
            return unsupported;
        };
        // assert-expr dispatches on the written symbol before resolving
        // lexical bindings in the resulting expression.
        match head.symbol() {
            Some("thrown?") => {
                return TestBody::continuing(match args {
                    [class, body @ ..] => self.check_expected_exception(class, body, None, env),
                    _ => false,
                });
            }
            Some("thrown-with-msg?") => {
                return TestBody::continuing(match args {
                    [class, pattern, body @ ..]
                        if !self.globals.has_root_write("clojure.core", "re-find") =>
                    {
                        self.check_expected_exception(class, body, Some(pattern), env)
                    }
                    _ => false,
                });
            }
            Some("instance?") => {
                let Some(args) = args.get(..2) else {
                    return unsupported;
                };
                // The stock method evaluates the first two operands and
                // calls the qualified core function on the resulting locals.
                let operator = Form {
                    kind: Kind::Symbol(CORE_INSTANCE.into()),
                    span: head.span,
                };
                return self.check_test_predicate(&operator, args, form.span, env);
            }
            _ => {}
        }
        if head.symbol().is_some_and(|name| env.contains_key(name)) {
            return unsupported;
        }
        let Some(("clojure.core", predicate)) = trusted_name(self.model, shadowed, head) else {
            return unsupported;
        };
        if self.globals.has_root_write("clojure.core", predicate) {
            return unsupported;
        }
        if matches!(
            predicate,
            "=" | "nil?"
                | "some?"
                | "true?"
                | "false?"
                | "not"
                | "instance?"
                | "map?"
                | "vector?"
                | "fn?"
                | "ifn?"
                | "qualified-keyword?"
                | "qualified-ident?"
        ) || scalar_predicate_type(predicate).is_some()
        {
            return self.check_test_predicate(head, args, form.span, env);
        }
        // Clojure's default assertion expands macros and special forms as written.
        let special =
            matches!(predicate, "do" | "if" | "try" | "throw") && head.symbol() == Some(predicate);
        let modeled_macro = core_binding(predicate) == Some(CoreBinding::Macro)
            && self
                .standard_core_name(head, env)
                .as_deref()
                .is_some_and(is_modeled_call);
        if special || modeled_macro {
            self.check_test_expression(form, env)
        } else {
            unsupported
        }
    }

    fn check_test_expression(&mut self, form: &Form, env: &Env) -> TestBody {
        self.assertion_outcome(|checker| {
            let value = checker.infer(form, env);
            let covered = value.is_rejected() || !value.known.contains_unknown();
            (value, covered)
        })
    }

    fn check_test_predicate(
        &mut self,
        head: &Form,
        args: &[Form],
        span: Span,
        env: &Env,
    ) -> TestBody {
        // Standard assert-expr evaluates predicate arguments once, then applies
        // the predicate. Its truth value belongs to the test runner.
        self.assertion_outcome(|checker| {
            let callable = checker.prepare_callable(head, env);
            let args: Vec<_> = checker.eval_args(args, env, callable.returns()).collect();
            let covered = args
                .iter()
                .all(|(value, _)| value.is_rejected() || !value.known.contains_unknown());
            let invoked = call_returns(&args);
            let value = checker.call_prepared(&callable, args, span, env, invoked);
            (value, covered)
        })
    }

    fn assertion_outcome(&mut self, check: impl FnOnce(&mut Self) -> (Value, bool)) -> TestBody {
        let enclosing = self.throws.replace(Throws::default());
        let (value, covered) = check(self);
        let thrown = std::mem::replace(&mut self.throws, enclosing).unwrap();
        TestBody {
            covered,
            // Standard is reports exceptions. A diverging operand still stops the test.
            reaches_next: !value.stops_evaluation() || thrown.can_throw(),
        }
    }

    fn check_assertion_rows(
        &mut self,
        args: &[Form],
        env: &Env,
        shadowed: &BTreeSet<&str>,
    ) -> TestBody {
        if !test_templates::standard_expansion(self.globals) {
            return TestBody::continuing(false);
        }
        let start = self.diagnostics.len();
        let mut reaches_next = true;
        let covered = test_templates::check_rows(args, |row| {
            let assertion = self.inspect_path(reaches_next, |checker| {
                checker.check_assertion(row, env, shadowed)
            });
            reaches_next &= assertion.reaches_next;
            assertion.covered
        });
        self.dedup_diagnostics(start);
        TestBody {
            covered,
            reaches_next,
        }
    }
}

fn trusted_name<'a>(
    model: &'a Model,
    shadowed: &BTreeSet<&str>,
    form: &'a Form,
) -> Option<(&'a str, &'a str)> {
    let Kind::Symbol(name) = &form.kind else {
        return None;
    };
    (model.runtime_alias_gap(name).is_none()
        && (name.contains('/') || !shadowed.contains(name.as_str())))
    .then(|| model.names.resolve_parts(name))
}
