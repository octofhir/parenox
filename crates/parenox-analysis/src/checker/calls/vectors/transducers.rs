//! Composition of stock transducers over fixed, ordinary sources.
use super::{
    ArgumentForms, Checker, Env, Form, Kind, LengthBounds, MAX_VECTOR_TRANSFORM_STEPS,
    PreparedCallable, Span, Type, Value, VectorOperation, eager_into_items, empty_map_destination,
    empty_map_value, literal_vector_value, narrow_by_type, nil_part, selection_possibilities,
};
use crate::types::{IntegerClass, IntegerRange, IntegerType};

struct Stage<'form, 'model> {
    operation: VectorOperation<'form>,
    callable: PreparedCallable<'form, 'model>,
    min_calls: i32,
    max_calls: i32,
    checked: bool,
}

impl Stage<'_, '_> {
    fn index(&self) -> Type {
        if self.min_calls == self.max_calls {
            Type::Integer(self.min_calls)
        } else {
            Type::Integral(IntegerType {
                class: IntegerClass::IntOrLong,
                range: IntegerRange::Interval(self.min_calls, self.max_calls),
            })
        }
    }
}

impl<'model> Checker<'model> {
    pub(super) fn collect_composed_transducers(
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
                let name = self.standard_core_name(operator, env)?;
                let operation = match name.as_str() {
                    "clojure.core/map" => VectorOperation::Map,
                    "clojure.core/map-indexed" => VectorOperation::MapIndexed,
                    "clojure.core/filter" | "clojure.core/remove" if !map => {
                        VectorOperation::Select {
                            predicate: callback,
                            keep_truthy: name == "clojure.core/filter",
                        }
                    }
                    "clojure.core/keep" if !map => VectorOperation::Keep,
                    "clojure.core/keep-indexed" if !map => VectorOperation::KeepIndexed,
                    _ => return None,
                };
                Some((operation, callback))
            })
            .collect::<Option<Vec<_>>>()?;
        let start = self.diagnostics.len();
        let (prepared, reachable) = self.prepare_composed_stages(&stages, env);
        // A nested source can recurse through this path. Keep the stage
        // evaluation temporaries out of its stack frames.
        let input = self.infer_path(source, env, reachable, false);
        let result = self.run_composed_transducers(prepared, map, source, input, span, env);
        self.explain_projected_arguments(start, std::slice::from_ref(source));
        self.dedup_diagnostics(start);
        Some(result)
    }

    #[inline(never)]
    fn prepare_composed_stages<'form>(
        &mut self,
        stages: &[(VectorOperation<'form>, &'form Form)],
        env: &Env,
    ) -> (Vec<Stage<'form, 'model>>, bool) {
        let mut reachable = self.path_reachable;
        let mut prepared = Vec::with_capacity(stages.len());
        for &(operation, callback) in stages {
            let callable =
                self.inspect_path(reachable, |checker| checker.prepare_callable(callback, env));
            reachable &= callable.returns();
            prepared.push(Stage {
                operation,
                callable,
                min_calls: 0,
                max_calls: 0,
                checked: false,
            });
        }
        (prepared, reachable)
    }

    #[inline(never)]
    fn run_composed_transducers(
        &mut self,
        mut prepared: Vec<Stage<'_, 'model>>,
        map: bool,
        source: &Form,
        input: Value,
        span: Span,
        env: &Env,
    ) -> Value {
        if input.stops_evaluation() {
            self.compile_unvisited_stages(&prepared, span, env);
            return input;
        }
        let Some(items) = eager_into_items(&input) else {
            for stage in &prepared {
                self.withhold_callback_facts(&stage.callable, env);
            }
            self.compile_unvisited_stages(&prepared, span, env);
            return self.unchecked_form(
                source.span,
                "Composed transducers need a fixed ordinary vector, list or Nil source",
            );
        };

        let written = source.vector().filter(|forms| forms.len() == items.len());
        let mut destination = map.then(empty_map_value);
        let mut values = Vec::with_capacity(if map { 0 } else { items.len() });
        let mut minimum = 0;
        'items: for (index, ty) in items.iter().enumerate() {
            let mut written_item = written.map(|forms| &forms[index]);
            let mut item_span = written_item.map_or(source.span, |form| form.span);
            let mut item = input.position_value(ty.clone(), index);
            let mut optional = false;
            // Each element runs through the entire pipeline before the next
            // element arrives, so later stages observe earlier callback effects.
            for stage in &mut prepared {
                if self.vector_transform_steps >= MAX_VECTOR_TRANSFORM_STEPS {
                    self.type_query = None;
                    self.compile_unvisited_stages(&prepared, span, env);
                    return self.unchecked_form(
                        span,
                        &format!(
                            "Vector callback step analysis limit ({MAX_VECTOR_TRANSFORM_STEPS}) exceeded"
                        ),
                    );
                }
                self.vector_transform_steps += 1;
                let indexed = stage.operation.indexed();
                let selected =
                    matches!(stage.operation, VectorOperation::Select { .. }).then(|| item.clone());
                let callable = &stage.callable;
                let arguments = if indexed {
                    vec![
                        (Value::new(stage.index()), callable.span),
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
                let result =
                    self.call_prepared_with_forms(callable, arguments, forms, span, env, true);
                stage.checked = true;
                if result.stops_evaluation() {
                    if optional {
                        // The item can be absent on a path that reaches the
                        // next source item. A call that throws cannot add to
                        // the index on that path.
                        continue 'items;
                    }
                    self.compile_unvisited_stages(&prepared, span, env);
                    return result;
                }
                stage.min_calls += i32::from(!optional);
                stage.max_calls += 1;
                if let (
                    VectorOperation::Select {
                        predicate,
                        keep_truthy,
                    },
                    Some(mut retained),
                ) = (stage.operation, selected)
                {
                    let (may_keep, may_drop) = selection_possibilities(&result.known, keep_truthy);
                    if !may_keep {
                        continue 'items;
                    }
                    optional |= may_drop;
                    retained.narrow(self.filtered_element(
                        retained.known.clone(),
                        predicate,
                        env,
                        keep_truthy,
                    ));
                    item = retained;
                    continue;
                }
                item = result;
                if stage.operation.removes_nil() && nil_part(&item.known) != Type::Never {
                    let retained = narrow_by_type(&item.known, &Type::Nil, false);
                    if retained == Type::Never {
                        continue 'items;
                    }
                    optional = true;
                    item.narrow(retained);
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
                minimum += usize::from(!optional);
                values.push(item);
            }
        }
        self.compile_unvisited_stages(&prepared, span, env);
        destination.unwrap_or_else(|| {
            let len = values.len();
            if minimum == len {
                literal_vector_value(values.into_iter(), len, true)
            } else {
                let element = Type::union(values.into_iter().map(|value| value.known));
                let bounds = LengthBounds {
                    min: minimum,
                    max: Some(len),
                };
                Value::new(Type::BoundedCollection(
                    Box::new(Type::Vector(Box::new(element))),
                    bounds,
                ))
            }
        })
    }

    fn compile_unvisited_stages(&mut self, prepared: &[Stage<'_, '_>], span: Span, env: &Env) {
        for stage in prepared.iter().filter(|stage| !stage.checked) {
            self.call_prepared(&stage.callable, Vec::new(), span, env, false);
        }
    }
}
