//! Composition of stock mapping transducers over fixed, ordinary sources.
use super::{
    ArgumentForms, Checker, Env, Form, Kind, MAX_VECTOR_TRANSFORM_STEPS, PreparedCallable, Span,
    Type, Value, VectorOperation, eager_into_items, empty_map_destination, empty_map_value,
    literal_vector_value,
};

impl<'model> Checker<'model> {
    pub(super) fn collect_composed_mappings(
        &mut self,
        target: &Form,
        forms: &[Form],
        source: &Form,
        span: Span,
        env: &Env,
    ) -> Option<Value> {
        let map = empty_map_destination(target);
        if forms.is_empty()
            || !(map || matches!(&target.kind, Kind::Vector(items) if items.is_empty()))
        {
            return None;
        }
        let stages = forms
            .iter()
            .map(|stage| {
                let Kind::List(parts) = &stage.kind else {
                    return None;
                };
                let [operator, callback] = parts.as_slice() else {
                    return None;
                };
                let operation = match self.standard_core_name(operator, env)?.as_str() {
                    "clojure.core/map" => VectorOperation::Map,
                    "clojure.core/map-indexed" => VectorOperation::MapIndexed,
                    _ => return None,
                };
                Some((operation, callback))
            })
            .collect::<Option<Vec<_>>>()?;
        let start = self.diagnostics.len();
        let result = self.run_composed_mappings(&stages, map, source, span, env);
        self.explain_projected_arguments(start, std::slice::from_ref(source));
        self.dedup_diagnostics(start);
        Some(result)
    }

    fn run_composed_mappings<'form>(
        &mut self,
        stages: &[(VectorOperation<'form>, &'form Form)],
        map: bool,
        source: &Form,
        span: Span,
        env: &Env,
    ) -> Value {
        let mut reachable = self.path_reachable;
        let mut prepared = Vec::with_capacity(stages.len());
        for &(operation, callback) in stages {
            let callable =
                self.inspect_path(reachable, |checker| checker.prepare_callable(callback, env));
            reachable &= callable.returns();
            prepared.push((operation, callable));
        }
        let input = self.infer_path(source, env, reachable, false);
        if input.stops_evaluation() {
            self.compile_unused_mappings(&prepared, span, env);
            return input;
        }
        let Some(items) = eager_into_items(&input) else {
            for (_, callable) in &prepared {
                self.withhold_callback_facts(callable, env);
            }
            self.compile_unused_mappings(&prepared, span, env);
            return self.unchecked_form(
                source.span,
                "Composed mapping transducers need a fixed ordinary vector, list or Nil source",
            );
        };
        if items.is_empty() {
            self.compile_unused_mappings(&prepared, span, env);
        }

        let written = source.vector().filter(|forms| forms.len() == items.len());
        let mut destination = map.then(empty_map_value);
        let mut values = Vec::with_capacity(if map { 0 } else { items.len() });
        for (index, ty) in items.iter().enumerate() {
            let mut written_item = written.map(|forms| &forms[index]);
            let mut item_span = written_item.map_or(source.span, |form| form.span);
            let mut item = input.position_value(ty.clone(), index);
            // Each element runs through the entire pipeline before the next
            // element arrives, so later stages observe earlier callback effects.
            for (stage, (operation, callable)) in prepared.iter().enumerate() {
                if self.vector_transform_steps >= MAX_VECTOR_TRANSFORM_STEPS {
                    self.type_query = None;
                    self.compile_unused_mappings(&prepared[stage..], span, env);
                    return self.unchecked_form(
                        span,
                        &format!(
                            "Vector callback step analysis limit ({MAX_VECTOR_TRANSFORM_STEPS}) exceeded"
                        ),
                    );
                }
                self.vector_transform_steps += 1;
                let indexed = operation.indexed();
                let arguments = if indexed {
                    let ordinal = i32::try_from(index).expect("vector callback step limit");
                    vec![
                        (Value::new(Type::Integer(ordinal)), callable.span),
                        (item, item_span),
                    ]
                } else {
                    vec![(item, item_span)]
                };
                let projected = [None, written_item];
                let forms = if written_item.is_some() {
                    ArgumentForms::Projected(&projected[usize::from(!indexed)..])
                } else {
                    ArgumentForms::Unavailable
                };
                item = self.call_prepared_with_forms(callable, arguments, forms, span, env, true);
                if item.stops_evaluation() {
                    if index == 0 {
                        self.compile_unused_mappings(&prepared[stage + 1..], span, env);
                    }
                    return item;
                }
                item_span = callable.span;
                written_item = None;
            }
            if let Some(map) = &mut destination {
                let updated = self.append_map_entry(map, &item, item_span, None);
                if updated.stops_evaluation() || updated.known == Type::Unknown {
                    return updated;
                }
                *map = updated;
            } else {
                values.push(item);
            }
        }
        destination.unwrap_or_else(|| {
            let len = values.len();
            literal_vector_value(values.into_iter(), len, true)
        })
    }

    fn compile_unused_mappings(
        &mut self,
        prepared: &[(VectorOperation<'_>, PreparedCallable<'_, '_>)],
        span: Span,
        env: &Env,
    ) {
        for (_, callable) in prepared {
            self.call_prepared(callable, Vec::new(), span, env, false);
        }
    }
}
