//! Calls whose final input supplies zero or more positional arguments.
use std::collections::BTreeSet;

use super::super::{LiteralContainer, metadata::MetadataTarget};
use super::sequences::{definitely_not_seqable, iteration_may_throw};
use super::{
    ArgumentForms, CallOperands, Callable, Checker, Env, OperandTail, PreparedCallable, Value,
    arity_counts, builtin_arities, call_returns, key_callable_name, vectors::CollectionError,
    vectors::element_type,
};
use crate::Diagnostic;
use crate::checker::model::SourceArities;
use crate::reader::{Form, Kind, Span};
use crate::types::{Arity, IntegerType, LengthBounds, MAX_TUPLE_ITEMS, Signature, Type};

const MAX_SPREAD_ALTERNATIVES: usize = 16;
const MAX_SPREAD_EXPANSIONS: usize = 128;
const CORE_STR: &str = "clojure.core/str";

struct OpenSpread<'a> {
    element: &'a Type,
    lengths: LengthBounds,
    span: Span,
    notes: &'a [String],
}

impl Checker<'_> {
    pub(super) fn apply_form(&mut self, forms: &[Form], span: Span, env: &Env) -> Value {
        let [apply, callee, prefix @ .., spread] = forms else {
            self.error(
                "PNX2554",
                span,
                "apply expects a function and a final collection",
            );
            return Value::new(Type::Unknown);
        };
        self.with_callback_choice(callee, env, |checker, selected, scope| {
            checker.apply_using(apply, selected, prefix, spread, span, scope)
        })
    }

    fn apply_using(
        &mut self,
        apply: &Form,
        callee: &Form,
        prefix: &[Form],
        spread: &Form,
        span: Span,
        env: &Env,
    ) -> Value {
        let callable = self.prepare_callable(callee, env);
        if let Callable::Value(function) = &callable.kind
            && matches!(function.known, Type::Function(_))
            && let Some(tail) = self.exact_spread(spread, env)
        {
            let operands = CallOperands {
                prefix,
                tail,
                vector_metadata: matches!(spread.kind, Kind::Metadata(..)).then_some(spread),
            };
            let mut args = self.call_args(function, operands, span, env);
            if let Some(outcome) = args.tail_outcome.take() {
                return *outcome;
            }
            let written: Vec<_> = operands.iter().map(Some).collect();
            return self.call_value(
                function,
                args.arguments(ArgumentForms::Projected(&written)),
                callable.span,
                span,
            );
        }
        let mut args: Vec<_> = self.eval_args(prefix, env, callable.returns()).collect();
        let reachable = callable.returns() && call_returns(&args);
        if prefix.is_empty()
            && matches!(&callable.kind, Callable::Builtin(name) if name == CORE_STR)
            && self.standard_core_name(apply, env).as_deref() == Some("clojure.core/apply")
            && let Some((mapper, source)) = self.string_mapping(spread, env)
        {
            return self.apply_string_mapping(mapper, source, env);
        }
        if let Some(items) = spread.vector() {
            // The literal's syntax supplies every position even for large vectors.
            args.extend(self.eval_args(items, env, reachable));
            let invoked = reachable && call_returns(&args);
            if let Some(value) =
                self.literal_metadata_outcome(spread, env, invoked, MetadataTarget::Vector)
            {
                self.call_prepared(&callable, args, span, env, false);
                return value;
            }
            let written: Vec<_> = prefix.iter().chain(items).map(Some).collect();
            return self.call_prepared_with_forms(
                &callable,
                args,
                ArgumentForms::Projected(&written),
                span,
                env,
                invoked,
            );
        }
        if apply
            .symbol()
            .is_some_and(|name| self.model.can_use_standard_core(name, self.globals))
            && let Some((constructor, operands)) = self.standard_collection_call(spread, env)
            && constructor == "clojure.core/concat"
        {
            // concat constructs a lazy result only after evaluating all its
            // operands. Traversing the proved vectors adds no effects.
            let inputs: Vec<_> = self.eval_args(operands, env, reachable).collect();
            if !reachable || !call_returns(&inputs) {
                return self.call_prepared(&callable, args, span, env, false);
            }
            let mut projected: Vec<_> = prefix.iter().map(Some).collect();
            if let Err(unproven) =
                append_concat_arguments(&mut args, &mut projected, inputs, operands)
            {
                self.withhold_callback_facts(&callable, env);
                self.call_prepared(&callable, Vec::new(), span, env, false);
                return self.unchecked_form(
                    unproven,
                    "apply through concat currently needs proven ordinary vector or Nil operands",
                );
            }
            let start = self.diagnostics.len();
            let result = self.call_prepared_with_forms(
                &callable,
                args,
                ArgumentForms::Projected(&projected),
                span,
                env,
                true,
            );
            for form in operands.iter().filter(|form| form.vector().is_none()) {
                self.explain_spread_elements(start, form.span);
            }
            return result;
        }
        let collection = self.infer_path(spread, env, reachable, false);
        if collection.known == Type::Never {
            return self.call_prepared(&callable, args, span, env, false);
        }
        if collection.unproven_tuple_traversal() {
            self.withhold_callback_facts(&callable, env);
            self.call_prepared(&callable, Vec::new(), span, env, false);
            return self.unchecked_tuple_traversal("clojure.core/apply", spread.span);
        }
        let types = match &collection.known {
            Type::Union(types) => types.as_slice(),
            ty => std::slice::from_ref(ty),
        };
        if types.len() > MAX_SPREAD_ALTERNATIVES {
            return self.unsupported(spread.span, "apply has too many possible collection shapes");
        }
        let mut result = Value::new(Type::Never);
        for shape in types {
            if iteration_may_throw(shape) {
                self.may_throw();
            }
            let exact_sequence;
            let ty = match shape {
                Type::BoundedCollection(_, bounds)
                    if bounds.max == Some(bounds.min) && bounds.min <= MAX_TUPLE_ITEMS =>
                {
                    exact_sequence = self.seq_type(shape, "clojure.core/apply", spread.span);
                    &exact_sequence
                }
                _ => shape,
            };
            let elements = match ty {
                Type::Nil => &[][..],
                Type::Vector(element) if **element == Type::Never => &[][..],
                Type::Tuple(elements) | Type::SeqTuple(elements) | Type::ListTuple(elements) => {
                    elements
                }
                Type::MapEntry(elements) => elements.as_slice(),
                Type::Vector(element) | Type::Seq(element) | Type::List(element) => {
                    let open = OpenSpread {
                        element,
                        lengths: shape.length_bounds(),
                        span: spread.span,
                        notes: &collection.notes,
                    };
                    result = result.join(self.apply_open(&callable, &args, open, span));
                    continue;
                }
                Type::BoundedCollection(_, lengths) => {
                    let element = element_type(ty.clone()).unwrap_or_else(|_| {
                        unreachable!("a bounded collection has an element type")
                    });
                    let open = OpenSpread {
                        element: &element,
                        lengths: *lengths,
                        span: spread.span,
                        notes: &collection.notes,
                    };
                    result =
                        result.join(self.apply_bounded_callback(&callable, &args, open, span, env));
                    continue;
                }
                Type::Unknown => return Value::new(Type::Unknown),
                ty => {
                    if matches!(element_type(ty.clone()), Err(CollectionError::NotSeqable)) {
                        self.error(
                            "PNX2322",
                            spread.span,
                            format!(
                                "apply expects a seqable final argument, got {}",
                                ty.inferred()
                            ),
                        );
                        self.may_throw();
                        return Value::new(Type::Unknown);
                    }
                    return self.unsupported(
                        spread.span,
                        "apply needs a final collection with a known argument count",
                    );
                }
            };
            let mut actual = Vec::with_capacity(args.len() + elements.len());
            actual.extend(args.iter().cloned());
            actual.extend(
                elements
                    .iter()
                    .enumerate()
                    .map(|(index, ty)| (collection.position_value(ty.clone(), index), spread.span)),
            );
            let start = self.diagnostics.len();
            let value = self.call_prepared(&callable, actual, span, env, true);
            self.explain_spread_elements(start, spread.span);
            result = result.join(value);
        }
        result
    }

    fn string_mapping<'form>(
        &self,
        spread: &'form Form,
        env: &Env,
    ) -> Option<(&'form Form, &'form Form)> {
        let Kind::List(forms) = &spread.kind else {
            return None;
        };
        let [operator, mapper, source] = forms.as_slice() else {
            return None;
        };
        if self.standard_core_name(operator, env)?.as_str() != "clojure.core/map" {
            return None;
        }
        let stringifier = match &mapper.kind {
            Kind::Symbol(_) => mapper,
            Kind::List(parts) => {
                let [operator, target, ..] = parts.as_slice() else {
                    return None;
                };
                if self.standard_core_name(operator, env)?.as_str() != "clojure.core/partial" {
                    return None;
                }
                target
            }
            _ => return None,
        };
        (self.standard_core_name(stringifier, env)?.as_str() == CORE_STR)
            .then_some((mapper, source))
    }

    fn apply_string_mapping(&mut self, mapper: &Form, source: &Form, env: &Env) -> Value {
        let callable = self.prepare_callable(mapper, env);
        let returns = callable.returns();
        let mut arguments = match callable.kind {
            Callable::Builtin(name) if name == CORE_STR => Vec::new(),
            Callable::Partial(wrapper) if matches!(&wrapper.target.kind, Callable::Builtin(name) if name == CORE_STR) => {
                wrapper.prefix
            }
            _ => {
                return self.unchecked_form(mapper.span, "The mapped str callback is unconfirmed");
            }
        };
        let stopped_prefix = arguments.iter().find(|(value, _)| value.stops_evaluation());
        let input = self.infer_path(source, env, returns && stopped_prefix.is_none(), false);
        if let Some((value, _)) = stopped_prefix {
            return value.clone();
        }
        if input.known == Type::Never || input.is_rejected() {
            return input;
        }
        if input.known.contains_unknown() {
            self.may_throw();
            return Value::new(Type::Unknown);
        }
        let items = match (&input.known, &input.literal_container) {
            (Type::Nil, _) => &[][..],
            (Type::Tuple(items), Some(LiteralContainer::Vector(_))) => items,
            (ty, _) if definitely_not_seqable(ty) => {
                self.error(
                    "PNX2322",
                    source.span,
                    format!("map expects a seqable collection, got {}", ty.inferred()),
                );
                self.illegal_argument();
                return Value::rejected_runtime_call();
            }
            _ => {
                return self.unchecked_form(
                    source.span,
                    "apply str through map needs a proven ordinary finite vector or Nil",
                );
            }
        };
        if arguments.iter().any(|(value, _)| value.is_rejected()) {
            return Value::rejected_call();
        }
        // The mapped values are already strings, so consuming each one cannot
        // run a conversion before a later map invocation. The capture expressions
        // were evaluated once even when the input is empty.
        let mapped: Vec<_> = items
            .iter()
            .map(|item| {
                arguments.push((Value::new(item.clone()), source.span));
                let result = Value::new(self.str_result(&arguments));
                arguments.pop();
                (result, source.span)
            })
            .collect();
        Value::new(self.str_result(&mapped))
    }

    fn exact_spread<'form>(&self, form: &'form Form, env: &Env) -> Option<OperandTail<'form>> {
        if matches!(form.kind, Kind::Nil) {
            return Some(OperandTail::Items(&[]));
        }
        if let Some(items) = form.vector() {
            return Some(OperandTail::Items(items));
        }
        let (constructor, operands) = self.standard_collection_call(form, env)?;
        match constructor.as_str() {
            "clojure.core/list" => Some(OperandTail::Items(operands)),
            "clojure.core/concat"
                if operands
                    .iter()
                    .all(|operand| matches!(operand.kind, Kind::Vector(_) | Kind::Nil)) =>
            {
                Some(OperandTail::Concat(operands))
            }
            _ => None,
        }
    }

    fn standard_collection_call<'form>(
        &self,
        form: &'form Form,
        env: &Env,
    ) -> Option<(String, &'form [Form])> {
        let Kind::List(forms) = &form.kind else {
            return None;
        };
        let (head, operands) = forms.split_first()?;
        Some((self.standard_core_name(head, env)?, operands))
    }

    fn apply_bounded_callback(
        &mut self,
        callable: &PreparedCallable<'_, '_>,
        prefix: &[(Value, Span)],
        spread: OpenSpread<'_>,
        span: Span,
        env: &Env,
    ) -> Value {
        let minimum = spread.lengths.min;
        let Some(maximum) = spread
            .lengths
            .max
            .filter(|&max| max <= MAX_TUPLE_ITEMS && max - minimum < MAX_SPREAD_ALTERNATIVES)
        else {
            return self.apply_open(callable, prefix, spread, span);
        };
        if !matches!(
            callable.kind,
            Callable::Inline(_) | Callable::Captured { .. } | Callable::Scoped(_)
        ) {
            return self.apply_open(callable, prefix, spread, span);
        }
        let expansions = maximum - minimum + 1;
        if self.apply_expansions + expansions > MAX_SPREAD_EXPANSIONS {
            self.type_query = None;
            self.withhold_callback_facts(callable, env);
            self.call_prepared(callable, Vec::new(), span, env, false);
            return self.unsupported(
                spread.span,
                format!("apply bounded spread analysis limit ({MAX_SPREAD_EXPANSIONS}) exceeded"),
            );
        }
        self.apply_expansions += expansions;

        let item = Value::with_notes(spread.element.clone(), spread.notes.to_vec());
        let mut args = prefix.to_vec();
        let mut result = Value::new(Type::Never);
        let start = self.diagnostics.len();
        for count in minimum..=maximum {
            args.resize(prefix.len() + count, (item.clone(), spread.span));
            result = result.join(self.call_prepared(callable, args.clone(), span, env, true));
        }
        self.dedup_diagnostics(start);
        self.explain_spread_elements(start, spread.span);
        result
    }

    fn apply_open(
        &mut self,
        callable: &PreparedCallable<'_, '_>,
        prefix: &[(Value, Span)],
        spread: OpenSpread<'_>,
        span: Span,
    ) -> Value {
        let with_prefix = |length: usize| prefix.len().saturating_add(length);
        let lengths = LengthBounds {
            min: with_prefix(spread.lengths.min),
            max: spread.lengths.max.map(with_prefix),
        };
        let element = Value::with_notes(spread.element.clone(), spread.notes.to_vec());
        let start = self.diagnostics.len();
        let result = match &callable.kind {
            Callable::Partial(wrapper) => {
                let arguments: Vec<_> = wrapper.prefix.iter().chain(prefix).cloned().collect();
                return self.apply_open(&wrapper.target, &arguments, spread, span);
            }
            Callable::Unchecked { name, arities } => {
                return self.apply_source_arities(
                    name,
                    arities,
                    lengths,
                    callable.span,
                    spread.span,
                );
            }
            Callable::Value(function) => match &function.known {
                Type::Function(signatures)
                    if signatures.iter().any(|sig| sig.parameters.is_some()) =>
                {
                    self.unsupported(
                        spread.span,
                        "apply cannot infer a type parameter from an open spread",
                    )
                }
                Type::Function(signatures) => {
                    let arities: Vec<_> = signatures.iter().map(Signature::arity).collect();
                    self.check_spread_arities(&arities, lengths, spread.span);
                    let value = self.check_spread_signatures(
                        signatures,
                        prefix,
                        lengths,
                        &element,
                        spread.span,
                    );
                    if let Some(contract) = &function.contract {
                        for diagnostic in &mut self.diagnostics[start..] {
                            diagnostic.contract = Some(contract.as_ref().clone());
                        }
                    }
                    value
                }
                key if matches!(key, Type::Map(_)) || key_callable_name(key).is_some() => {
                    self.check_spread_arities(
                        &[Arity::Fixed(1), Arity::Fixed(2)],
                        lengths,
                        spread.span,
                    );
                    self.may_throw();
                    Value::new(Type::Unknown)
                }
                ty if matches!(ty, Type::Set(_)) || ty.is_vector() => {
                    self.check_spread_arities(&[Arity::Fixed(1)], lengths, spread.span);
                    self.may_throw();
                    Value::new(Type::Unknown)
                }
                Type::Unknown => Value::new(Type::Unknown),
                _ => self.unsupported(
                    callable.span,
                    format!("Calling {} is not supported", function.ty),
                ),
            },
            Callable::Builtin(name) if name == "clojure.core/list" => {
                let items = prefix.iter().map(|(value, _)| value.known.clone());
                let sequence = Type::List(Box::new(Type::union(
                    items.chain(std::iter::once(element.known.clone())),
                )));
                Value::new(if lengths.min == 0 {
                    Type::union([Type::empty_list(), sequence])
                } else {
                    sequence
                })
            }
            Callable::Builtin(name) if name == "clojure.core/str" => {
                self.may_throw();
                Value::new(Type::String)
            }
            Callable::Builtin(name) if super::arithmetic::integer_comparison(name).is_some() => {
                self.check_spread_arities(builtin_arities(name), lengths, spread.span);
                self.note_builtin_contract(start, name);
                self.may_throw();
                Value::new(Type::Boolean)
            }
            Callable::Builtin(name)
                if matches!(name.as_str(), "clojure.core/min" | "clojure.core/max") =>
            {
                self.check_spread_arities(builtin_arities(name), lengths, spread.span);
                let result = self.open_extremum(name, prefix, &element, lengths.min);
                self.note_builtin_contract(start, name);
                result
            }
            Callable::Builtin(name)
                if !matches!(
                    name.as_str(),
                    "clojure.core/conj"
                        | "clojure.core/aget"
                        | "clojure.core/aset"
                        | "clojure.core/concat"
                        | "clojure.core/interleave"
                        | "clojure.core/merge"
                        | "clojure.core/disj"
                        | "clojure.core/dissoc"
                ) && super::primitive_array_setter(name).is_none() =>
            {
                let arities = builtin_arities(name);
                self.check_spread_arities(arities, lengths, spread.span);
                self.note_builtin_contract(start, name);
                if let [Arity::Variadic(required)] = arities {
                    // Check representative operands without allocating according to :min-count.
                    let mut actual = prefix.to_vec();
                    actual.resize((prefix.len() + 1).max(*required), (element, spread.span));
                    let result = self.builtin(name, &actual, span, None);
                    self.may_throw();
                    match name.as_str() {
                        "clojure.core/+" | "clojure.core/-" | "clojure.core/*"
                            if result.known.exact_long_value().is_some() =>
                        {
                            Value::new(Type::Integral(IntegerType::FIXED))
                        }
                        "clojure.core/=" | "clojure.core/not=" => Value::new(Type::Boolean),
                        _ => result,
                    }
                } else {
                    self.may_throw();
                    Value::new(Type::Unknown)
                }
            }
            _ => self.unsupported(
                spread.span,
                "apply cannot infer every argument count for this callback and collection",
            ),
        };
        self.explain_spread_elements(start, spread.span);
        result
    }

    fn check_spread_arities(&mut self, arities: &[Arity], lengths: LengthBounds, span: Span) {
        if let Some(missing) = first_unsupported_count(arities, lengths) {
            self.error(
                "PNX2554",
                span,
                format!(
                    "apply may pass {missing} arguments, but the function expects {}",
                    arity_counts(arities.iter().copied())
                ),
            );
        }
    }

    fn apply_source_arities(
        &mut self,
        name: &str,
        arities: &SourceArities,
        lengths: LengthBounds,
        callee_span: Span,
        spread_span: Span,
    ) -> Value {
        if !self.path_reachable {
            return Value::new(Type::Never);
        }
        let Some(missing) = first_unsupported_count(&arities.counts, lengths) else {
            return self.unchecked_function(name, callee_span);
        };
        let accepts_some = arities.counts.iter().any(|arity| match *arity {
            Arity::Fixed(count) => lengths.includes(count),
            Arity::Variadic(required) => lengths.max.is_none_or(|max| max >= required),
        });
        let expected = arity_counts(arities.counts.iter().copied());
        let (mut diagnostic, result) = if accepts_some {
            self.may_throw();
            (
                Diagnostic::analysis_gap(
                    "PNX9001",
                    spread_span,
                    format!(
                        "Cannot prove the argument count for {name}: apply may pass {missing}, expected {expected}"
                    ),
                ),
                Type::Unknown,
            )
        } else {
            self.arity_error();
            let min = lengths.min;
            let actual = match lengths.max {
                Some(max) if min == max => min.to_string(),
                Some(max) => format!("between {min} and {max}"),
                None => format!("at least {min}"),
            };
            (
                Diagnostic::new(
                    "PNX2554",
                    spread_span,
                    format!("apply passes {actual} arguments to {name}, which expects {expected}"),
                ),
                Type::Never,
            )
        };
        diagnostic.contract = Some(arities.origin.clone());
        self.diagnostics.push(diagnostic);
        Value::new(result)
    }

    fn check_spread_signatures(
        &mut self,
        signatures: &[Signature],
        prefix: &[(Value, Span)],
        lengths: LengthBounds,
        element: &Value,
        span: Span,
    ) -> Value {
        self.may_throw();
        let matching: Vec<_> = signatures
            .iter()
            .filter(|signature| {
                let required = signature.args.len();
                if signature.rest.is_none() {
                    return lengths.includes(required);
                }
                // At the variadic arity's minimum, the fixed clause wins.
                lengths.max.is_none_or(|max| {
                    max > required
                        || (max == required
                            && !signatures
                                .iter()
                                .any(|sig| sig.arity() == Arity::Fixed(required)))
                })
            })
            .collect();
        if matching.is_empty() {
            return Value::new(Type::Unknown);
        }
        for (index, (value, span)) in prefix.iter().enumerate() {
            let expected: BTreeSet<_> = matching
                .iter()
                .filter_map(|sig| sig.args.get(index).or(sig.rest.as_ref()))
                .collect();
            for ty in expected {
                self.expect(value, ty, *span, &format!("Argument {}", index + 1));
            }
        }
        let expected_elements: BTreeSet<_> = matching
            .iter()
            .flat_map(|sig| {
                let rest = sig
                    .rest
                    .as_ref()
                    .filter(|_| lengths.max.is_none_or(|max| max > sig.args.len()));
                sig.args.iter().skip(prefix.len()).chain(rest)
            })
            .collect();
        for ty in expected_elements {
            self.expect(element, ty, span, "apply collection elements");
        }
        Value::new(Type::union(matching.iter().map(|sig| sig.ret.clone())))
    }

    fn explain_spread_elements(&mut self, start: usize, span: Span) {
        for diagnostic in &mut self.diagnostics[start..] {
            if diagnostic.code == "PNX2322" && diagnostic.span == span {
                diagnostic.suggestions.clear();
                diagnostic.help = Some(
                    "Check the elements of the final collection against the function's argument types.".into(),
                );
            }
        }
    }
}

fn first_unsupported_count(arities: &[Arity], lengths: LengthBounds) -> Option<usize> {
    // One count above the largest fixed arity represents the unbounded tail.
    // For a variadic arm all counts at or above its required count are covered.
    let boundary = arities
        .iter()
        .map(|arity| match *arity {
            Arity::Fixed(count) => count + 1,
            Arity::Variadic(required) => required,
        })
        .max()
        .unwrap_or(lengths.min)
        .max(lengths.min);
    let end = lengths.max.map_or(boundary, |max| max.min(boundary));
    (lengths.min..=end).find(|&count| !arities.iter().any(|arity| arity.accepts(count)))
}

fn append_concat_arguments<'form>(
    args: &mut Vec<(Value, Span)>,
    projected: &mut Vec<Option<&'form Form>>,
    inputs: Vec<(Value, Span)>,
    operands: &'form [Form],
) -> Result<(), Span> {
    for ((input, span), form) in inputs.into_iter().zip(operands) {
        if input.known == Type::Nil {
            continue;
        }
        let (Type::Tuple(items), Some(container @ LiteralContainer::Vector(_))) =
            (input.known, input.literal_container)
        else {
            return Err(span);
        };
        let literal = form.vector().filter(|forms| forms.len() == items.len());
        for (index, ty) in items.into_vec().into_iter().enumerate() {
            let site = literal.map_or(form, |forms| &forms[index]);
            let mut value = Value::with_notes(ty, input.notes.clone());
            value.literal_container = container.position_child(index).cloned();
            args.push((value, site.span));
            projected.push(Some(site));
        }
    }
    Ok(())
}
