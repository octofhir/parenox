//! Clojure try, catch and finally scopes.
use super::{ExceptionClass, ExceptionMessage, THROWABLE_DESCRIPTOR, THROWN_WITH_MSG, Throws};
use crate::checker::bindings::dotted_binding_error;
use crate::checker::{Checker, Env, LiteralContainer, Value, metadata::JavaTypeHint};
use crate::reader::{Form, Kind};
use crate::types::{Compatibility, Type};
use crate::{ContractOrigin, Diagnostic};

struct Handler<'a> {
    class: Option<ExceptionClass>,
    class_name: &'a str,
    binding: &'a str,
    body: &'a [Form],
}

impl Checker<'_> {
    pub(in crate::checker) fn exception_member_result(
        &self,
        receiver: &Value,
        class: Option<&str>,
        member: &str,
    ) -> Option<(Type, &'static str)> {
        let Some(LiteralContainer::ExceptionInfo(facts)) = &receiver.literal_container else {
            return None;
        };
        if !class.is_none_or(|class| {
            ExceptionClass::resolve(class)
                .is_some_and(|hint| hint.catches(Some(&ExceptionClass::ExceptionInfo)))
        }) {
            return None;
        }
        match member {
            "getMessage" => Some((facts.message.result_type(), "Ljava/lang/String;")),
            "getCause" => Some((facts.cause.clone(), THROWABLE_DESCRIPTOR)),
            _ => None,
        }
    }

    pub(in crate::checker) fn check_expected_exception(
        &mut self,
        class: &Form,
        body: &[Form],
        pattern: Option<&Form>,
        env: &Env,
    ) -> bool {
        let Some(handler) = class
            .symbol()
            .and_then(|name| self.exception_class(name).ok())
        else {
            return false;
        };
        let start = self.diagnostics.len();
        let enclosing = self.throws.replace(Throws::default());
        let value = self.body(body, env, false);
        let thrown = std::mem::replace(&mut self.throws, enclosing).unwrap();
        // Suppress a deliberate error when a single expression is proved to
        // fail with the expected exception. Keep findings in mixed paths
        // and multi-expression bodies where their origin can be ambiguous.
        if body.len() == 1
            && value.stops_evaluation()
            && thrown.all_caught_by(&handler)
            && matches!(&self.diagnostics[start..], [finding] if matches!(finding.code.as_str(), "PNX2322" | "PNX2801"))
        {
            self.diagnostics.truncate(start);
        }
        let covered = value.is_rejected() || !value.known.contains_unknown();
        if let Some(pattern) = pattern {
            let message = thrown.caught_message(&handler);
            let enclosing = self.throws.take();
            let regex = self.infer_path(pattern, env, message.is_some(), false);
            self.throws = enclosing;
            if let Some(message) = message
                && !regex.stops_evaluation()
            {
                self.expect(
                    &regex,
                    &Type::Pattern,
                    pattern.span,
                    "thrown-with-msg? pattern",
                );
                if regex.known.subtype_of(&Type::Pattern) {
                    match message {
                        ExceptionMessage::Nil => self.expect(
                            &Value::new(Type::Nil),
                            &Type::String,
                            class.span,
                            "thrown-with-msg? exception message",
                        ),
                        ExceptionMessage::Unknown if covered => {
                            let mut finding = Diagnostic::analysis_gap(
                                "PNX9001",
                                class.span,
                                "thrown-with-msg? cannot prove the caught exception has a non-nil message",
                            );
                            finding.contract = Some(ContractOrigin::builtin(THROWN_WITH_MSG));
                            self.diagnostics.push(finding);
                        }
                        ExceptionMessage::Unknown | ExceptionMessage::NonNil => {}
                    }
                }
            }
        }
        covered
    }

    pub(in crate::checker) fn try_form(&mut self, forms: &[Form], env: &Env, tail: bool) -> Value {
        let first_clause = forms
            .iter()
            .position(|form| matches!(list_head(form), Some("catch" | "finally")))
            .unwrap_or(forms.len());
        let (body, clauses) = forms.split_at(first_clause);
        let mut handlers = Vec::new();
        let mut finally = &[][..];
        for (index, clause) in clauses.iter().enumerate() {
            match list_head(clause) {
                Some("catch") => {
                    let Some(handler) = self.read_catch(clause) else {
                        return Value::new(Type::Unknown);
                    };
                    handlers.push(handler);
                }
                Some("finally") if index + 1 == clauses.len() => {
                    let Kind::List(parts) = &clause.without_metadata().kind else {
                        unreachable!()
                    };
                    finally = &parts[1..];
                }
                Some("finally") => {
                    self.error(
                        "PNX1001",
                        clause.span,
                        "finally must be the last clause of try",
                    );
                    return Value::new(Type::Unknown);
                }
                _ => {
                    self.error(
                        "PNX1001",
                        clause.span,
                        "Only catch or finally can follow a catch clause",
                    );
                    return Value::new(Type::Unknown);
                }
            }
        }
        let previous = self
            .recur_target
            .as_mut()
            .map(|target| std::mem::replace(&mut target.blocked_by_try, true));
        let result = self.try_outcomes(body, handlers, finally, env, tail);
        if let Some((target, previous)) = self.recur_target.as_mut().zip(previous) {
            target.blocked_by_try = previous;
        }
        result
    }

    fn read_catch<'a>(&mut self, form: &'a Form) -> Option<Handler<'a>> {
        let Kind::List(parts) = &form.without_metadata().kind else {
            unreachable!()
        };
        let [_, class, binding, body @ ..] = parts.as_slice() else {
            self.error(
                "PNX1001",
                form.span,
                "catch requires an exception class and binding",
            );
            return None;
        };
        let Some(name) = class.symbol() else {
            self.error("PNX1001", class.span, "catch requires a class symbol");
            return None;
        };
        let binding_span = binding.without_metadata().span;
        let Some(binding) = binding
            .symbol()
            .filter(|symbol| !symbol.contains('/') || *symbol == "/")
        else {
            self.error(
                "PNX1001",
                binding.span,
                "catch requires an unqualified binding symbol",
            );
            return None;
        };
        if let Some(diagnostic) = dotted_binding_error(binding, binding_span) {
            self.diagnostics.push(diagnostic);
            return None;
        }
        let resolved = match self.exception_class(name) {
            Ok(class) => Some(class),
            Err(Compatibility::Mismatch) => {
                self.error(
                    "PNX1001",
                    class.span,
                    format!("Catch class {name} must extend Throwable"),
                );
                return None;
            }
            Err(_) => {
                self.unsupported(
                    class.span,
                    format!("Catch class {name} is outside the supported JVM exception classes"),
                );
                None
            }
        };
        Some(Handler {
            class: resolved,
            class_name: name,
            binding,
            body,
        })
    }

    fn try_outcomes(
        &mut self,
        body: &[Form],
        handlers: Vec<Handler<'_>>,
        finally: &[Form],
        env: &Env,
        tail: bool,
    ) -> Value {
        let enclosing = self.throws.replace(Throws::default());
        let mut result = self.body(body, env, tail);
        let mut pending = self.throws.replace(Throws::default()).unwrap();
        let mut handled = Vec::<ExceptionClass>::new();
        for handler in handlers {
            let class = handler.class.as_ref();
            let caught = if handled.iter().any(|previous| previous.catches(class)) {
                None
            } else {
                pending.take_matching(class)
            };
            let reachable = caught.is_some();
            let mut value = Value::new(Type::Never);
            if let Some((ty, facts)) = caught {
                value = Value::new(ty);
                value.literal_container = facts.map(LiteralContainer::ExceptionInfo);
            }
            let mut local = env.clone();
            local.insert(handler.binding.to_owned(), value);
            local.set_java_hint(
                handler.binding,
                JavaTypeHint::Symbol(self.model.class_name(handler.class_name).to_owned()),
            );
            let caught = self.check_path(reachable, |checker| {
                checker.body(handler.body, &local, false)
            });
            result = result.join(caught);
            handled.extend(handler.class);
        }
        let handler_throws = self.throws.replace(Throws::default()).unwrap();
        pending.extend(handler_throws);
        let cleanup = self.check_path(
            result.known != Type::Never || pending.can_throw(),
            |checker| checker.body(finally, env, false),
        );
        let cleanup_throws = std::mem::replace(&mut self.throws, enclosing).unwrap();
        if let Some(enclosing) = &mut self.throws {
            enclosing.extend(cleanup_throws);
            if cleanup.known != Type::Never {
                enclosing.extend(pending);
            }
        }
        if cleanup.known == Type::Never {
            cleanup
        } else {
            result
        }
    }
}

fn list_head(form: &Form) -> Option<&str> {
    if let Kind::List(parts) = &form.without_metadata().kind {
        parts.first().and_then(Form::symbol)
    } else {
        None
    }
}
