//! Reductions that pass an accumulator, key and value.
use super::{
    Callable, Checker, Env, MAX_REDUCE_ALTERNATIVES, MAX_REDUCE_STEPS, PreparedCallable, Value,
    bounded_state, reducer_argument,
};
use crate::checker::{LiteralContainer, calls::boxed_array_element, flow::has_closed_scalar_class};
use crate::reader::{Form, Kind, Span};
use crate::types::{IntegerClass, IntegerType, JvmArrayClass, LengthBounds, MAX_TUPLE_ITEMS, Type};
use crate::{ContractOrigin, Diagnostic};

struct KvCall<'a, 'form, 'model> {
    callable: &'a PreparedCallable<'form, 'model>,
    initial: (Value, Span),
    source: &'a Form,
    notes: &'a [String],
    span: Span,
    env: &'a Env,
    literal_list: bool,
    array_length: Option<usize>,
}

#[derive(Clone, Copy)]
enum Items {
    Entries,
    Indexed(LengthBounds),
}

impl Checker<'_> {
    pub(in crate::checker::calls) fn reduce_kv_form(
        &mut self,
        forms: &[Form],
        span: Span,
        env: &Env,
    ) -> Value {
        let [reducer, _, source] = forms else {
            self.error(
                "PNX2554",
                span,
                "reduce-kv expects a reducer, an initial value and a collection",
            );
            return Value::new(Type::Unknown);
        };
        let callable = self.prepare_callable(reducer, env);
        let (initial, (collection, _)) = {
            let mut inputs = self.eval_args(&forms[1..], env, callable.returns());
            (inputs.next().unwrap(), inputs.next().unwrap())
        };
        if collection.known == Type::Never {
            self.call_prepared(&callable, Vec::new(), span, env, false);
            return Value::new(Type::Never);
        }
        if collection.unproven_tuple_traversal() {
            self.withhold_callback_facts(&callable, env);
            self.call_prepared(&callable, Vec::new(), span, env, false);
            return self.unchecked_tuple_traversal("clojure.core/reduce-kv", source.span);
        }
        let call = KvCall {
            callable: &callable,
            initial,
            source,
            notes: &collection.notes,
            span,
            env,
            literal_list: matches!(
                collection.literal_container,
                Some(LiteralContainer::List(_))
            ),
            array_length: collection.known_array_length(),
        };
        let start = self.diagnostics.len();
        let result = self.reduce_kv_type(&collection.known, &call);
        self.dedup_diagnostics(start);
        result
    }

    fn reduce_kv_type(&mut self, ty: &Type, call: &KvCall<'_, '_, '_>) -> Value {
        match ty {
            Type::Nil => self.reduce_kv_empty(call),
            ty if ty.is_opaque_value() => self.reduce_kv_unproved(call),
            Type::Union(parts) if parts.len() <= MAX_REDUCE_ALTERNATIVES => {
                let results = parts.iter().map(|part| self.reduce_kv_type(part, call));
                results.fold(Value::new(Type::Never), Value::join)
            }
            Type::Union(_) => self.unsupported(
                call.source.span,
                "reduce-kv has too many possible collection shapes",
            ),
            Type::Parameter(parameter) if let Some(upper) = &parameter.upper => {
                self.reduce_kv_type(upper, call)
            }
            Type::BoundedCollection(collection, bounds)
                if matches!(collection.as_ref(), Type::Vector(_)) =>
            {
                self.reduce_kv_native(collection, *bounds, call)
            }
            Type::BoundedCollection(collection, bounds) if **collection == Type::String => {
                self.reduce_kv_characters(*bounds, call)
            }
            Type::BoundedCollection(collection, _) => self.reduce_kv_type(collection, call),
            Type::ListTuple(_) if call.literal_list => {
                self.reduce_kv_items(ty, Items::Entries, call)
            }
            Type::Map(_) | Type::Tuple(_) | Type::Vector(_) => {
                self.reduce_kv_native(ty, ty.length_bounds(), call)
            }
            Type::JvmArray(class) => self.reduce_kv_array(*class, call),
            Type::Str(_) | Type::String => self.reduce_kv_characters(ty.length_bounds(), call),
            Type::Parameter(_) => self.reduce_kv_unproved(call),
            Type::MapEntry(_)
            | Type::Seq(_)
            | Type::SeqTuple(_)
            | Type::List(_)
            | Type::ListTuple(_)
            | Type::Set(_) => self.unsupported(
                call.source.span,
                "reduce-kv analysis currently supports maps, vectors and Nil",
            ),
            _ => {
                self.error(
                    "PNX2322",
                    call.source.span,
                    format!(
                        "reduce-kv expects a map, vector or Nil, got {}",
                        ty.inferred()
                    ),
                );
                self.illegal_argument();
                Value::new(Type::Never)
            }
        }
    }

    fn reduce_kv_characters(&mut self, bounds: LengthBounds, call: &KvCall<'_, '_, '_>) -> Value {
        if bounds.max == Some(0) {
            return self.reduce_kv_empty(call);
        }
        if bounds.min > 0 {
            return self.check_reduce_kv_entry(call, &Type::Character, call.source.span);
        }
        self.class_cast();
        self.note_reduce_kv_gap(
            call.source.span,
            "Cannot prove this string is empty; its characters are not JVM map entries",
        );
        self.reduce_kv_empty(call)
    }

    fn reduce_kv_array(&mut self, class: JvmArrayClass, call: &KvCall<'_, '_, '_>) -> Value {
        match (class, call.array_length) {
            (_, Some(0)) => self.reduce_kv_empty(call),
            (class, Some(_)) if !matches!(class, JvmArrayClass::Any | JvmArrayClass::Reference) => {
                self.check_reduce_kv_entry(call, &boxed_array_element(class), call.source.span)
            }
            _ => {
                self.call_prepared(call.callable, Vec::new(), call.span, call.env, false);
                self.withhold_callback_facts(call.callable, call.env);
                self.reduce_kv_gap(
                    call.source.span,
                    "Cannot prove this array is empty or supplies JVM map entries",
                )
            }
        }
    }

    fn reduce_kv_native(
        &mut self,
        ty: &Type,
        bounds: LengthBounds,
        call: &KvCall<'_, '_, '_>,
    ) -> Value {
        // Native maps and vectors cast the reducer even when empty.
        if let Callable::Value(function) = &call.callable.kind
            && !reducer_argument(&function.known)
        {
            let mut diagnostic = Diagnostic::type_mismatch(
                call.callable.span,
                "Reducer supplied to reduce-kv",
                "Callable or Nil".into(),
                function.ty.to_string(),
            );
            diagnostic.contract = Some(ContractOrigin::builtin("clojure.core/reduce-kv"));
            self.diagnostics.push(diagnostic);
            self.class_cast();
            return Value::new(Type::Never);
        }
        if matches!(ty, Type::Map(_)) {
            let entries = self.seq_type(ty, "reduce-kv", call.source.span);
            return self.reduce_kv_items(&entries, Items::Entries, call);
        }
        if let Type::Vector(element) = ty
            && bounds.max == Some(bounds.min)
            && bounds.min <= MAX_TUPLE_ITEMS
        {
            let tuple = Type::Tuple(vec![element.as_ref().clone(); bounds.min].into());
            return self.reduce_kv_items(&tuple, Items::Indexed(bounds), call);
        }
        self.reduce_kv_items(ty, Items::Indexed(bounds), call)
    }

    fn reduce_kv_unproved(&mut self, call: &KvCall<'_, '_, '_>) -> Value {
        self.call_prepared(call.callable, Vec::new(), call.span, call.env, false);
        self.withhold_callback_facts(call.callable, call.env);
        self.reduce_kv_gap(
            call.source.span,
            "Cannot prove the input supports reduce-kv traversal",
        )
    }

    fn reduce_kv_gap(&mut self, span: Span, message: &str) -> Value {
        self.may_throw();
        self.note_reduce_kv_gap(span, message);
        Value::new(Type::Unknown)
    }

    fn note_reduce_kv_gap(&mut self, span: Span, message: &str) {
        let mut diagnostic = Diagnostic::analysis_gap("PNX9001", span, message);
        diagnostic.contract = Some(ContractOrigin::builtin("clojure.core/reduce-kv"));
        self.diagnostics.push(diagnostic);
    }

    fn reduce_kv_items(&mut self, ty: &Type, items: Items, call: &KvCall<'_, '_, '_>) -> Value {
        match ty {
            Type::Nil => self.reduce_kv_empty(call),
            Type::Vector(item) if **item == Type::Never => self.reduce_kv_empty(call),
            Type::Union(parts) => parts
                .iter()
                .map(|part| self.reduce_kv_items(part, items, call))
                .fold(Value::new(Type::Never), Value::join),
            Type::Tuple(values) | Type::SeqTuple(values) | Type::ListTuple(values) => {
                if values.is_empty() {
                    return self.reduce_kv_empty(call);
                }
                let literal = match &call.source.kind {
                    Kind::List(parts) if call.literal_list => {
                        parts.split_first().and_then(|(operator, items)| {
                            (self.standard_core_name(operator, call.env).as_deref()
                                == Some("clojure.core/list"))
                            .then_some(items)
                        })
                    }
                    _ => call.source.vector(),
                }
                .filter(|forms| forms.len() == values.len());
                self.reduce_exact_with(
                    call.initial.clone(),
                    values.iter(),
                    call.span,
                    |checker, accumulator, value, step| {
                        let item_span =
                            literal.map_or(call.source.span, |forms| forms[step - 1].span);
                        let index = matches!(items, Items::Indexed(_)).then(|| {
                            Type::Integer(i32::try_from(step - 1).expect("fixed vector length"))
                        });
                        checker.reduce_kv_step(call, accumulator, value, item_span, index, step)
                    },
                )
            }
            Type::Vector(value) | Type::Seq(value) | Type::List(value) => {
                let bounds = match items {
                    Items::Entries => LengthBounds::NONEMPTY,
                    Items::Indexed(bounds) => bounds,
                };
                if bounds.max == Some(0) {
                    return self.reduce_kv_empty(call);
                }
                let result = if bounds.includes(0) {
                    call.initial.0.clone()
                } else {
                    Value::new(Type::Never)
                };
                self.reduce_open_with(
                    call.initial.clone(),
                    result,
                    bounds,
                    "reduce-kv",
                    call.span,
                    |checker, accumulator, step| {
                        let index = matches!(items, Items::Indexed(_)).then_some(Type::Integral(
                            IntegerType {
                                class: IntegerClass::IntOrLong,
                                ..IntegerType::FIXED_INT32
                            },
                        ));
                        checker.reduce_kv_step(
                            call,
                            accumulator,
                            value,
                            call.source.span,
                            index,
                            step,
                        )
                    },
                )
            }
            Type::Unknown => Value::new(Type::Unknown),
            _ => unreachable!("a modeled reduction source supplies indexed values or map entries"),
        }
    }

    fn reduce_kv_empty(&mut self, call: &KvCall<'_, '_, '_>) -> Value {
        self.call_prepared(call.callable, Vec::new(), call.span, call.env, false);
        call.initial.0.clone()
    }

    fn reduce_kv_step(
        &mut self,
        call: &KvCall<'_, '_, '_>,
        accumulator: (Value, Span),
        item: &Type,
        item_span: Span,
        index: Option<Type>,
        step: usize,
    ) -> Value {
        if !bounded_state(std::slice::from_ref(&accumulator.0)) {
            return self.unsupported(
                call.span,
                "reduce-kv accumulator shape exceeds the analysis limit",
            );
        }
        let invoke = |checker: &mut Self, accumulator, key, value: &Type| {
            let key = (Value::new(key), call.source.span);
            let value = (
                Value::with_notes(value.clone(), call.notes.to_vec()),
                item_span,
            );
            checker.reduce_step(
                call.callable,
                [accumulator, key, value],
                Some(call.source.span),
                call.span,
                call.env,
                step,
            )
        };
        if let Some(index) = index {
            return invoke(self, accumulator, index, item);
        }
        let entries = match item {
            Type::Union(parts) => parts.as_slice(),
            _ => std::slice::from_ref(item),
        };
        // Invoke each pair together. Combining keys and values independently
        // would introduce impossible arguments for a heterogeneous map.
        let mut result = Value::new(Type::Never);
        for entry in entries {
            let next = if let Type::MapEntry(pair) = entry {
                let [key, value] = pair.as_ref();
                invoke(self, accumulator.clone(), key.clone(), value)
            } else {
                self.check_reduce_kv_entry(call, entry, item_span)
            };
            if next.known == Type::Unknown && self.reduction_steps >= MAX_REDUCE_STEPS {
                return next;
            }
            result = result.join(next);
        }
        result
    }

    fn check_reduce_kv_entry(
        &mut self,
        call: &KvCall<'_, '_, '_>,
        entry: &Type,
        span: Span,
    ) -> Value {
        self.call_prepared(call.callable, Vec::new(), call.span, call.env, false);
        if !has_closed_scalar_class(entry) && !matches!(entry, Type::Uuid | Type::JvmArray(_)) {
            self.withhold_callback_facts(call.callable, call.env);
            return self.reduce_kv_gap(span, "Cannot prove the list element is a JVM map entry");
        }
        if *entry == Type::Nil {
            self.null_pointer();
        } else {
            self.class_cast();
        }
        let mut diagnostic = Diagnostic::type_mismatch(
            span,
            "Element of reduce-kv input",
            "java.util.Map.Entry".into(),
            entry.inferred().to_string(),
        );
        diagnostic.contract = Some(ContractOrigin::builtin("clojure.core/reduce-kv"));
        self.diagnostics.push(diagnostic);
        Value::new(Type::Never)
    }
}
