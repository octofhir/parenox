//! Deferred callbacks for lazy sequence operations.
use super::{
    CORE_IDENTITY, CORE_VECTOR, Callable, Checker, Env, LiteralContainer, PreparedCallable, Value,
    call_returns, nil_part, predicate_type,
    sequences::{bounded_sequence_value, definitely_not_seqable},
    vectors::{VectorOperation, element_type},
};
use crate::ContractKind;
use crate::reader::{Form, Span};
use crate::types::{IntegerClass, IntegerRange, IntegerType, LengthBounds, Type};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum LazyTransform {
    Map,
    MapIndexed,
    Filter,
    Remove,
    Keep,
    KeepIndexed,
}

impl LazyTransform {
    fn name(self) -> &'static str {
        match self {
            Self::Map => "map",
            Self::MapIndexed => "map-indexed",
            Self::Filter => "filter",
            Self::Remove => "remove",
            Self::Keep => "keep",
            Self::KeepIndexed => "keep-indexed",
        }
    }

    fn indexed(self) -> bool {
        matches!(self, Self::MapIndexed | Self::KeepIndexed)
    }

    fn keeps_truthy(self) -> Option<bool> {
        match self {
            Self::Filter => Some(true),
            Self::Remove => Some(false),
            _ => None,
        }
    }

    fn removes_nil(self) -> bool {
        matches!(self, Self::Keep | Self::KeepIndexed)
    }
}

fn callback_index(max_length: Option<usize>) -> Type {
    let last = max_length
        .and_then(|max| max.checked_sub(1))
        .and_then(|last| i32::try_from(last).ok());
    Type::Integral(IntegerType {
        class: IntegerClass::IntOrLong,
        range: match last {
            Some(0) => IntegerRange::Exact(0),
            Some(last) => IntegerRange::Interval(0, last),
            None => IntegerRange::Any,
        },
    })
}

fn selection_can_prove_empty(callable: &PreparedCallable<'_, '_>, input: &Value) -> bool {
    let Callable::Builtin(name) = &callable.kind else {
        return false;
    };
    let pure_predicate = matches!(
        name.as_str(),
        CORE_IDENTITY
            | "clojure.core/nil?"
            | "clojure.core/some?"
            | "clojure.core/map?"
            | "clojure.core/vector?"
    ) || predicate_type(name).is_some();
    pure_predicate
        && (matches!(input.known, Type::Nil | Type::Str(_) | Type::String)
            || input
                .literal_container
                .as_ref()
                .is_some_and(|proof| proof.proves_ordinary_collection_class(&input.known)))
}

impl Checker<'_> {
    pub(super) fn lazy_transform(
        &mut self,
        operation: LazyTransform,
        forms: &[Form],
        span: Span,
        env: &Env,
    ) -> Value {
        let name = operation.name();
        let [head, callback, sources @ ..] = forms else {
            self.error(
                "PNX2554",
                span,
                format!("{name} expects at least a callback"),
            );
            self.arity_error();
            return Value::new(Type::Never);
        };
        if !self
            .model
            .can_use_standard_core(head.symbol().unwrap(), self.globals)
        {
            return self.unchecked_form(
                head.span,
                &format!("Standard clojure.core/{name} is unconfirmed"),
            );
        }
        self.with_callback_choice(callback, env, |checker, selected, scope| {
            let callable = checker.prepare_callable(selected, scope);
            let inputs = checker
                .eval_args(sources, scope, callable.returns())
                .collect::<Vec<_>>();
            if !callable.returns() || !call_returns(&inputs) {
                checker.call_prepared(&callable, Vec::new(), span, scope, false);
                return Value::new(Type::Never);
            }
            if operation != LazyTransform::Map && inputs.len() > 1 {
                checker.call_prepared(&callable, Vec::new(), span, scope, false);
                checker.error(
                    "PNX2554",
                    span,
                    format!("{name} expects a callback and at most one collection"),
                );
                checker.arity_error();
                return Value::new(Type::Never);
            }
            if inputs.is_empty() {
                checker.call_prepared(&callable, Vec::new(), span, scope, false);
                return checker.unchecked_form(
                    span,
                    &format!("Type analysis for an unapplied {name} transducer is unavailable"),
                );
            }
            // Constructing the lazy sequence evaluates the operands, but does
            // not traverse them or invoke the callback.
            let enclosing = checker.throws.take();
            let result = checker
                .fixed_lazy_transform(operation, &callable, &inputs, sources, span, scope)
                .unwrap_or_else(|| {
                    checker
                        .lazy_transform_items(operation, &callable, selected, inputs, span, scope)
                });
            checker.throws = enclosing;
            result
        })
    }

    fn fixed_lazy_transform(
        &mut self,
        operation: LazyTransform,
        callable: &PreparedCallable<'_, '_>,
        inputs: &[(Value, Span)],
        sources: &[Form],
        span: Span,
        env: &Env,
    ) -> Option<Value> {
        let name = match &callable.kind {
            Callable::Builtin(name) => name.as_str(),
            Callable::Value(value) if matches!(value.known, Type::Function(_)) => value
                .contract
                .as_ref()
                .filter(|origin| origin.kind == ContractKind::Builtin)?
                .name
                .as_str(),
            _ => return None,
        };
        // These callbacks perform no user code when given the selected
        // arguments. Their fixed results can describe a deferred traversal.
        if name != CORE_VECTOR
            && !(name == CORE_IDENTITY && !operation.indexed() && inputs.len() == 1)
        {
            return None;
        }
        let operation = match operation {
            LazyTransform::Map => VectorOperation::Map,
            LazyTransform::MapIndexed => VectorOperation::MapIndexed,
            LazyTransform::Filter | LazyTransform::Remove => return None,
            LazyTransform::Keep => VectorOperation::Keep,
            LazyTransform::KeepIndexed => VectorOperation::KeepIndexed,
        };
        let result =
            self.transform_fixed_vectors(callable, inputs, sources, operation, span, env)?;
        let Type::Tuple(items) = result.known else {
            return Some(result);
        };
        let children = result
            .literal_container
            .as_ref()
            .and_then(LiteralContainer::child_positions)
            .cloned()
            .unwrap_or_else(|| vec![None; items.len()].into());
        let mut sequence = Value::with_notes(Type::SeqTuple(items), result.notes);
        sequence.literal_container = Some(LiteralContainer::Positions(children));
        Some(sequence)
    }

    fn lazy_transform_items(
        &mut self,
        operation: LazyTransform,
        callable: &PreparedCallable<'_, '_>,
        callback: &Form,
        inputs: Vec<(Value, Span)>,
        span: Span,
        env: &Env,
    ) -> Value {
        let selection = operation.keeps_truthy();
        let exact_empty = selection.is_some() && selection_can_prove_empty(callable, &inputs[0].0);
        let mut lengths = LengthBounds {
            min: usize::MAX,
            max: None,
        };
        let mut lengths_known = true;
        let mut unsupported = false;
        let mut args = inputs
            .into_iter()
            .map(|(input, source)| {
                if input.unproven_tuple_traversal() {
                    unsupported = true;
                    return (
                        self.unchecked_tuple_traversal(operation.name(), source),
                        source,
                    );
                }
                let seq = self.lazy_source_seq(operation.name(), &input.known, source);
                lengths_known &= !matches!(seq, Type::Never | Type::Unknown);
                let source_lengths = input.known.length_bounds();
                let traversal_lengths = seq.length_bounds();
                lengths.min = lengths
                    .min
                    .min(source_lengths.min.max(traversal_lengths.min));
                lengths.max = lengths
                    .max
                    .into_iter()
                    .chain(source_lengths.max)
                    .chain(traversal_lengths.max)
                    .min();
                let element = element_type(seq)
                    .unwrap_or_else(|_| unreachable!("seq_type returns sequence shapes"));
                (input.traversal_element(element), source)
            })
            .collect::<Vec<_>>();
        let can_invoke = !unsupported && args.iter().all(|(arg, _)| arg.known != Type::Never);
        if unsupported {
            self.withhold_callback_facts(callable, env);
        }
        if operation.indexed() && can_invoke {
            let source = args[0].1;
            let max_length = if lengths_known { lengths.max } else { None };
            args.insert(0, (Value::new(callback_index(max_length)), source));
        }
        let selection_input = selection
            .filter(|_| can_invoke)
            .map(|truth| (args[0].0.known.clone(), truth));
        let item = self.call_prepared(callable, args, span, env, can_invoke);
        if lengths_known && !unsupported && lengths.max == Some(0) {
            return Value::new(Type::empty_seq());
        }
        if let Some((mut element, truth)) = selection_input {
            if !lengths_known || item.known == Type::Never || item.is_rejected() {
                lengths = LengthBounds::UNBOUNDED;
            } else {
                let may_be_truthy = item.known.truthy() != Type::Never;
                let may_be_falsey = item.known.falsey() != Type::Never;
                let (may_keep, may_drop) = if truth {
                    (may_be_truthy, may_be_falsey)
                } else {
                    (may_be_falsey, may_be_truthy)
                };
                if !may_keep {
                    // Realization can throw before the predicate returns.
                    lengths.min = 0;
                    if exact_empty {
                        lengths.max = Some(0);
                    }
                    element = Type::Never;
                } else if may_drop {
                    lengths.min = 0;
                    element = self.filtered_element(element, callback, env, truth);
                }
            }
            return bounded_sequence_value(element, lengths, item.notes);
        }
        let element = if unsupported {
            Type::Unknown
        } else {
            item.known
        };
        if !lengths_known || unsupported || element == Type::Never {
            lengths = LengthBounds::UNBOUNDED;
        }
        let element = if operation.removes_nil() && nil_part(&element) != Type::Never {
            let kept = element.without_nil();
            lengths.min = 0;
            if kept == Type::Never {
                lengths.max = Some(0);
            }
            kept
        } else {
            element
        };
        bounded_sequence_value(element, lengths, item.notes)
    }

    fn lazy_source_seq(&mut self, name: &str, ty: &Type, source: Span) -> Type {
        match ty {
            Type::Union(parts) => Type::union(
                parts
                    .iter()
                    .map(|part| self.lazy_source_seq(name, part, source)),
            ),
            Type::Parameter(parameter) if let Some(upper) = &parameter.upper => {
                self.lazy_source_seq(name, upper, source)
            }
            Type::Nil
            | Type::Never
            | Type::Unknown
            | Type::Any
            | Type::SpecCollection(_)
            | Type::BoundedCollection(..)
            | Type::Tuple(_)
            | Type::Vector(_)
            | Type::ListTuple(_)
            | Type::List(_)
            | Type::SeqTuple(_)
            | Type::Seq(_)
            | Type::MapEntry(_)
            | Type::Map(_)
            | Type::Set(_)
            | Type::String
            | Type::Str(_) => self.seq_type(ty, name, source),
            other if definitely_not_seqable(other) => self.seq_type(ty, name, source),
            _ => {
                self.unchecked_form(
                    source,
                    &format!("{name} traversal for this source type is unchecked"),
                )
                .known
            }
        }
    }
}
