//! Scope and cleanup for the standard with-open macro.
use super::{Checker, Env, Form, Span, Throws, Type, Value};
use crate::checker::bindings::{dotted_binding_error, raw_local_symbol};

struct Resource<'a> {
    binding: &'a Form,
    scope: Env,
    acquisition_throws: Throws,
}

impl Checker<'_> {
    pub(in crate::checker) fn with_open_form(
        &mut self,
        forms: &[Form],
        span: Span,
        env: &Env,
        tail: bool,
    ) -> Value {
        let Some((bindings, body)) = forms.split_first() else {
            self.error("PNX1001", span, "with-open requires a binding vector");
            return Value::new(Type::Unknown);
        };
        let Some(items) = bindings.vector() else {
            self.error(
                "PNX1001",
                bindings.span,
                "with-open requires a binding vector",
            );
            return Value::new(Type::Unknown);
        };
        let (pairs, rest) = items.as_chunks::<2>();
        if !rest.is_empty() {
            self.error(
                "PNX1001",
                bindings.span,
                "with-open requires binding/value pairs",
            );
            return Value::new(Type::Unknown);
        }
        if pairs.is_empty() {
            return self.body(body, env, tail);
        }
        for [binding, _] in pairs {
            let at = binding.without_metadata().span;
            let Some(name) = raw_local_symbol(binding) else {
                self.error(
                    "PNX1001",
                    at,
                    "with-open requires an unqualified resource name",
                );
                return Value::new(Type::Unknown);
            };
            if let Some(finding) = dotted_binding_error(name, at) {
                self.diagnostics.push(finding);
                return Value::new(Type::Unknown);
            }
        }

        let enclosing = self.throws.replace(Throws::default());
        let previous_block = self
            .recur_target
            .as_ref()
            .map(|target| target.blocked_by_try);
        let mut scope = env.clone();
        let mut reachable = self.path_reachable && env.reachable();
        let mut resources = Vec::with_capacity(pairs.len());
        for [binding, init] in pairs {
            reachable &= self.let_binding(binding, init, &mut scope, reachable);
            if reachable {
                resources.push(Resource {
                    binding,
                    scope: scope.resource_scope(binding.symbol().unwrap()),
                    acquisition_throws: self.throws.replace(Throws::default()).unwrap(),
                });
            }
            // In the stock expansion each successful acquisition wraps the
            // next initializer and the body in a new try/finally.
            if let Some(target) = &mut self.recur_target {
                target.blocked_by_try = true;
            }
        }

        let mut result = self.check_path(reachable, |checker| checker.body(body, &scope, tail));
        let mut pending = self.throws.replace(Throws::default()).unwrap();
        for resource in resources.into_iter().rev() {
            let cleanup = self.check_path(
                result.known != Type::Never || pending.can_throw(),
                |checker| checker.close_resource(resource.binding, &resource.scope),
            );
            let cleanup_throws = self.throws.replace(Throws::default()).unwrap();
            if cleanup.stops_evaluation() {
                result.narrow(Type::Never);
                pending = cleanup_throws;
            } else {
                pending.extend(cleanup_throws);
            }
            // This resource's initializer can fail before its finally exists.
            pending.extend(resource.acquisition_throws);
        }
        self.throws = enclosing;
        if let Some(outer) = &mut self.throws {
            outer.extend(pending);
        }
        if let Some((target, blocked)) = self.recur_target.as_mut().zip(previous_block) {
            target.blocked_by_try = blocked;
        }
        result
    }
}
