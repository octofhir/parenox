//! Contextual calls over eager Clojure collection inputs.
mod transducers;

use super::super::{
    Checker, Env, LiteralContainer, Value, exact_set_member, flow::has_closed_scalar_class,
    flow::narrow_by_type, flow::narrow_scalar_predicate, literal_vector_value,
    maps::copy_map_fields, maps::narrow_map_predicate, nil_part,
};
use super::{
    ArgumentForms, Callable, PreparedCallable, call_returns, narrow_emptiness,
    narrow_seq_emptiness, predicate_type,
    sequences::{SequenceSlice, collection_emptiness, definitely_not_seqable, iteration_may_throw},
};
use crate::reader::{Form, Kind, Span};
use crate::types::{
    Compatibility, ExtraFields, IntegerClass, IntegerType, LengthBounds, MAX_TUPLE_ITEMS, MapType,
    Type,
};
use crate::{ContractKind, ContractOrigin, Diagnostic};

const MAX_VECTOR_TRANSFORM_STEPS: usize = 128;

#[derive(Clone, Copy)]
pub(super) enum VectorOperation<'form> {
    Map,
    MapIndexed,
    Select {
        predicate: &'form Form,
        keep_truthy: bool,
    },
    Keep,
    KeepIndexed,
    MapEntries,
}

impl VectorOperation<'_> {
    fn indexed(self) -> bool {
        matches!(self, Self::MapIndexed | Self::KeepIndexed)
    }

    fn removes_nil(self) -> bool {
        matches!(self, Self::Keep | Self::KeepIndexed)
    }
}

pub(super) fn selection_possibilities(result: &Type, keep_truthy: bool) -> (bool, bool) {
    let truthy = result.truthy() != Type::Never;
    let falsey = result.falsey() != Type::Never;
    if keep_truthy {
        (truthy, falsey)
    } else {
        (falsey, truthy)
    }
}

struct FixedVector<'a> {
    items: &'a [Type],
    notes: &'a [String],
    container: &'a LiteralContainer,
    span: Span,
    literal: Option<&'a [Form]>,
}

fn empty_map_destination(form: &Form) -> bool {
    matches!(&form.kind, Kind::Map(items) if items.is_empty())
}

fn empty_map_value() -> Value {
    Value {
        literal_container: Some(LiteralContainer::Map(None)),
        ..Value::new(Type::Map(MapType {
            fields: Default::default(),
            extra: ExtraFields::Closed,
        }))
    }
}

fn fixed_into_items(source: &Value) -> Option<&[Type]> {
    match (&source.known, &source.literal_container) {
        (Type::Nil, _) => Some(&[]),
        (Type::Tuple(items), Some(LiteralContainer::Vector(_)))
        | (Type::ListTuple(items), Some(LiteralContainer::List(_)))
        | (Type::SeqTuple(items), Some(LiteralContainer::Positions(_))) => Some(items),
        _ => None,
    }
}

fn eager_into_items(source: &Value) -> Option<&[Type]> {
    if matches!(
        source.literal_container,
        Some(LiteralContainer::Positions(_))
    ) {
        // Cat reduces each input now. A sequence's fixed types alone do not
        // establish that realizing every input is effect-free.
        return None;
    }
    fixed_into_items(source)
}

pub(in crate::checker) fn vector_predicate(input: &Type) -> Type {
    match input {
        Type::Never => Type::Never,
        Type::Vector(_) | Type::Tuple(_) | Type::MapEntry(_) => Type::Bool(true),
        Type::BoundedCollection(collection, _) => vector_predicate(collection),
        Type::Nil
        | Type::Bool(_)
        | Type::Boolean
        | Type::String
        | Type::Str(_)
        | Type::Character
        | Type::Char(_)
        | Type::Keyword
        | Type::SpecKeyword
        | Type::Key(_)
        | Type::Symbol
        | Type::SimpleSymbol
        | Type::QualifiedSymbol
        | Type::Sym(_)
        | Type::Pattern
        | Type::Reduced(_)
        | Type::ListTuple(_)
        | Type::SeqTuple(_)
        | Type::Integer(_)
        | Type::Integral(IntegerType {
            class: IntegerClass::Fixed | IntegerClass::IntOrLong,
            ..
        }) => Type::Bool(false),
        Type::Union(parts) => Type::union(parts.iter().map(vector_predicate)),
        Type::Parameter(parameter) => parameter
            .upper
            .as_ref()
            .map_or(Type::Boolean, vector_predicate),
        // These wider domains can contain a user-defined IPersistentVector.
        _ => Type::Boolean,
    }
}

pub(in crate::checker) fn narrow_vector_predicate(input: &Type, truth: bool) -> Type {
    if let Type::Union(parts) = input {
        return Type::union(
            parts
                .iter()
                .map(|part| narrow_vector_predicate(part, truth)),
        );
    }
    match vector_predicate(input) {
        Type::Bool(result) if result != truth => Type::Never,
        Type::Boolean if truth && !matches!(input, Type::Parameter(_)) => {
            Type::Vector(Box::new(Type::Any))
        }
        _ => input.clone(),
    }
}

impl Checker<'_> {
    pub(super) fn shuffle(&mut self, (source, span): &(Value, Span)) -> Value {
        let ty = if source.is_literal_map() {
            self.class_cast();
            self.invalid_shuffle_input(&source.known, *span)
        } else if let Some(members) = source.exact_set_members() {
            shuffled_vector(
                Type::union(members.iter().cloned()),
                LengthBounds::exact(members.len()),
            )
        } else {
            self.shuffle_type(&source.known, *span)
        };
        if ty != Type::Never
            && !matches!(
                source.literal_container,
                Some(
                    LiteralContainer::Vector(_)
                        | LiteralContainer::List(_)
                        | LiteralContainer::Set(_)
                )
            )
        {
            // ArrayList copies the input eagerly, which can realize a lazy seq.
            self.may_throw();
        }
        if let Type::Tuple(items) = &ty
            && let [item] = items.as_ref()
        {
            let item = source.position_value(item.clone(), 0);
            let mut result = literal_vector_value(std::iter::once(item), 1, true);
            result.notes.clone_from(&source.notes);
            return result;
        }
        Value::with_notes(ty, source.notes.clone()).with_ordinary_tuple()
    }

    fn shuffle_type(&mut self, source: &Type, span: Span) -> Type {
        match source {
            Type::Never | Type::Unknown => source.clone(),
            Type::Nil => {
                self.null_pointer();
                self.invalid_shuffle_input(source, span)
            }
            Type::Union(parts) => {
                Type::union(parts.iter().map(|part| self.shuffle_type(part, span)))
            }
            Type::Parameter(parameter) if let Some(upper) = &parameter.upper => {
                self.shuffle_type(upper, span)
            }
            Type::JvmArray(_) => {
                self.class_cast();
                self.invalid_shuffle_input(source, span)
            }
            source if has_closed_scalar_class(source) => {
                self.class_cast();
                self.invalid_shuffle_input(source, span)
            }
            source => shuffle_collection_element(source).map_or_else(
                || {
                    self.unchecked_form(
                        span,
                        "Type analysis for shuffle cannot verify java.util.Collection on this source",
                    )
                    .known
                },
                |element| shuffled_vector(element, source.length_bounds()),
            ),
        }
    }

    fn invalid_shuffle_input(&mut self, source: &Type, span: Span) -> Type {
        self.diagnostics.push(Diagnostic::type_mismatch(
            span,
            "clojure.core/shuffle",
            "a non-nil java.util.Collection".into(),
            source.inferred().to_string(),
        ));
        Type::Never
    }

    pub(in crate::checker) fn assoc_vector(
        &mut self,
        (collection, span): &(Value, Span),
        pairs: &[[(Value, Span); 2]],
    ) -> Value {
        let (Type::Tuple(items), Some(vector @ LiteralContainer::Vector(_))) =
            (&collection.known, &collection.literal_container)
        else {
            return self.unchecked_form(*span, "Vector assoc needs a proven ordinary vector");
        };
        let mut items: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let mut value = Value::new(item.clone());
                value.literal_container = vector.position_child(index).cloned();
                value
            })
            .collect();
        const NAME: &str = "clojure.core/assoc";
        let start = self.diagnostics.len();
        for [(key, span), (value, _)] in pairs {
            let Some(index) = key.known.exact_long_value() else {
                let integer = Type::Integral(IntegerType::ANY);
                if key.literal_container.is_some()
                    || key.known.known_intersection(&integer) == Some(Type::Never)
                {
                    self.expect(key, &integer, *span, "Vector assoc index");
                    self.note_builtin_contract(start, NAME);
                    self.illegal_argument();
                    return Value::new(Type::Never);
                }
                return self.unchecked_form(*span, "Vector assoc needs a known integer index");
            };
            if key.known.may_be_byte_or_short() {
                self.illegal_argument();
            }
            let index = index as i32;
            let Some(position) = usize::try_from(index)
                .ok()
                .filter(|&index| index <= items.len())
            else {
                let mut diagnostic = Diagnostic::new(
                    "PNX2801",
                    *span,
                    format!(
                        "Index {index} is out of bounds for a vector of length {}",
                        items.len()
                    ),
                );
                diagnostic.help =
                    Some("Use an existing index or the vector's length to append.".into());
                self.diagnostics.push(diagnostic);
                self.note_builtin_contract(start, NAME);
                self.index_out_of_bounds();
                return Value::new(Type::Never);
            };
            if position == items.len() {
                items.push(value.clone());
            } else {
                items[position] = value.clone();
            }
        }
        let count = items.len();
        let mut result = literal_vector_value(items.into_iter(), count, true);
        result.notes.clone_from(&collection.notes);
        result
    }

    pub(super) fn collect_into(&mut self, forms: &[Form], span: Span, env: &Env) -> Option<Value> {
        let [into, target, operands @ ..] = forms else {
            return None;
        };
        if !self
            .model
            .can_use_standard_core(into.symbol()?, self.globals)
            || self.globals.has_root_write("clojure.core", "into")
        {
            return None;
        }
        if let [transducer, source] = operands
            && self.standard_core_name(transducer, env).as_deref() == Some("clojure.core/cat")
        {
            // Editable vector and set targets use the directly linked reducing
            // function in the stock three-argument implementation.
            return Some(self.collect_cat(target, source, env));
        }
        if self.globals.has_modeled_root_write("clojure.core/into") {
            return None;
        }
        match operands {
            [_] => {
                let args = self.typed_args(&forms[1..], env);
                Some(self.append_into_inputs(&args, &operands[0]))
            }
            [transducer, source] => {
                self.collect_vector_transducer(target, transducer, source, span, env)
            }
            _ => None,
        }
    }

    fn collect_cat(&mut self, target_form: &Form, source_form: &Form, env: &Env) -> Value {
        let target = self.infer(target_form, env);
        let source = self.infer_path(source_form, env, !target.stops_evaluation(), false);
        if target.stops_evaluation() || source.stops_evaluation() {
            return Value::new(Type::Never);
        }
        let fixed_set = target.exact_set_members().is_some();
        if !fixed_set && !matches!(target.literal_container, Some(LiteralContainer::Vector(_))) {
            return self.unchecked_form(
                target_form.span,
                "into with cat needs a proven ordinary vector or a set with exact members",
            );
        }
        let inputs = match self.cat_input(&source, source_form.span) {
            Ok(items) => items,
            Err(unavailable) => return Value::new(unavailable),
        };
        let written = source_form
            .vector()
            .filter(|items| items.len() == inputs.len());
        let mut values = Vec::new();
        for (index, ty) in inputs.iter().enumerate() {
            let input = source.position_value(ty.clone(), index);
            let span = written.map_or(source_form.span, |items| items[index].span);
            let items = match self.cat_input(&input, span) {
                Ok(items) => items,
                Err(unavailable) => return Value::new(unavailable),
            };
            if fixed_set && items.iter().any(|item| exact_set_member(item).is_none()) {
                return self.unchecked_form(
                    span,
                    "into with cat cannot prove hashing this input is safe",
                );
            }
            if values.len().saturating_add(items.len()) > MAX_TUPLE_ITEMS {
                return self
                    .unchecked_form(span, "into with cat exceeds the limit for fixed positions");
            }
            values.extend(
                items
                    .iter()
                    .enumerate()
                    .map(|(index, ty)| input.position_value(ty.clone(), index)),
            );
        }
        let len = values.len();
        let contents = literal_vector_value(values.into_iter(), len, true);
        self.append_into_inputs(
            &[(target, target_form.span), (contents, source_form.span)],
            source_form,
        )
    }

    fn cat_input<'a>(&mut self, input: &'a Value, span: Span) -> Result<&'a [Type], Type> {
        if let Some(items) = eager_into_items(input) {
            return Ok(items);
        }
        if definitely_not_seqable(&input.known) {
            self.illegal_argument();
            let mut diagnostic = Diagnostic::type_mismatch(
                span,
                "Input to into with cat",
                "Reducible, Seqable or Nil".into(),
                input.ty.to_string(),
            );
            diagnostic.contract = Some(ContractOrigin::builtin("clojure.core/cat"));
            self.diagnostics.push(diagnostic);
            Err(Type::Never)
        } else {
            Err(self
                .unchecked_form(
                    span,
                    "into with cat needs a fixed ordinary vector, list or Nil input",
                )
                .known)
        }
    }

    fn append_into_inputs(&mut self, args: &[(Value, Span)], written: &Form) -> Value {
        let [(target, target_span), (source, source_span)] = args else {
            unreachable!("two-argument into was selected");
        };
        if !call_returns(args) {
            return Value::new(Type::Never);
        }
        let source_items = fixed_into_items(source);
        if source_items.is_some_and(<[Type]>::is_empty) {
            return target.clone();
        }
        if target.known == Type::Nil {
            let Some(items) = source_items else {
                return self.unchecked_form(
                    *source_span,
                    "into needs a proven fixed source when the target is Nil",
                );
            };
            let mut result = Value::with_notes(
                Type::ListTuple(items.iter().rev().cloned().collect()),
                source.notes.clone(),
            );
            let children = source
                .literal_container
                .as_ref()
                .and_then(LiteralContainer::child_positions)
                .map(|children| children.iter().rev().cloned().collect());
            result.literal_container = Some(LiteralContainer::List(children));
            return result;
        }
        if source_items.is_some() && has_closed_scalar_class(&target.known) {
            self.class_cast();
            let mut diagnostic = Diagnostic::type_mismatch(
                *target_span,
                "Target of into with a nonempty source",
                "Clojure collection or Nil".into(),
                target.ty.to_string(),
            );
            diagnostic.contract = Some(ContractOrigin::builtin("clojure.core/into"));
            self.diagnostics.push(diagnostic);
            return Value::new(Type::Never);
        }
        if target.is_literal_map() {
            if let Some(result) = copy_map_fields(args) {
                return result;
            }
            let Some(items) = source_items else {
                return self.unchecked_form(
                    written.span,
                    "into needs a proven fixed sequence of entries",
                );
            };
            return self.append_map_inputs(
                target.clone(),
                (source, *source_span),
                items,
                Some(written),
                None,
            );
        }
        if target.is_literal_set() {
            return self.append_set_inputs(&args[0], &args[1], source_items);
        }
        let (Type::Tuple(target_items), Some(LiteralContainer::Vector(_))) =
            (&target.known, &target.literal_container)
        else {
            return self.unchecked_form(
                *target_span,
                "Cannot prove an ordinary vector, map or set target for two-argument into",
            );
        };
        let Some(source_items) = source_items else {
            return self.unchecked_form(
                *source_span,
                "Two-argument into needs a proven fixed source",
            );
        };
        let contents = [(target_items.as_ref(), target), (source_items, source)]
            .into_iter()
            .flat_map(|(items, value)| {
                items
                    .iter()
                    .enumerate()
                    .map(move |(index, item)| value.position_value(item.clone(), index))
            });
        let mut result =
            literal_vector_value(contents, target_items.len() + source_items.len(), true);
        result.notes.clone_from(&target.notes);
        result
    }

    fn append_map_inputs(
        &mut self,
        mut map: Value,
        (source, source_span): (&Value, Span),
        items: &[Type],
        written: Option<&Form>,
        origin: Option<&ContractOrigin>,
    ) -> Value {
        let literal = written
            .and_then(Form::vector)
            .filter(|forms| forms.len() == items.len());
        for (index, ty) in items.iter().enumerate() {
            let item = source.position_value(ty.clone(), index);
            let span = literal.map_or(source_span, |forms| forms[index].span);
            map = self.append_map_entry(&map, &item, span, origin);
            if map.stops_evaluation() || map.known == Type::Unknown {
                break;
            }
        }
        map
    }

    pub(super) fn map_from_fixed_entries(
        &mut self,
        source: &Value,
        span: Span,
        written: Option<&Form>,
        origin: Option<&ContractOrigin>,
    ) -> Option<Value> {
        let items = fixed_into_items(source)?;
        Some(self.append_map_inputs(empty_map_value(), (source, span), items, written, origin))
    }

    pub(super) fn append_map_entry(
        &mut self,
        map: &Value,
        item: &Value,
        span: Span,
        origin: Option<&ContractOrigin>,
    ) -> Value {
        let pair = match &item.known {
            Type::Nil => return map.clone(),
            Type::MapEntry(pair) => Some(pair.as_slice()),
            Type::Tuple(items)
                if matches!(item.literal_container, Some(LiteralContainer::Vector(_))) =>
            {
                Some(items.as_ref())
            }
            ty if definitely_not_seqable(ty) => None,
            _ => {
                return self.unchecked_form(
                    span,
                    "Cannot prove the map destination's input is a compatible entry",
                );
            }
        };
        let Some([key, value]) = pair else {
            self.illegal_argument();
            let name = origin.map_or("into", |origin| origin.name.as_str());
            let mut diagnostic = Diagnostic::type_mismatch(
                span,
                &format!("Item supplied to {name}"),
                "Map entry or two-element vector".into(),
                item.ty.to_string(),
            );
            diagnostic.contract = Some(
                origin
                    .cloned()
                    .unwrap_or_else(|| ContractOrigin::builtin("clojure.core/into")),
            );
            self.diagnostics.push(diagnostic);
            return Value::new(Type::Never);
        };
        if !matches!(
            key,
            Type::Nil
                | Type::Bool(_)
                | Type::Char(_)
                | Type::Integer(_)
                | Type::Key(_)
                | Type::Str(_)
                | Type::Sym(_)
        ) {
            return self
                .unchecked_form(span, "Cannot prove the map entry has a supported exact key");
        }
        self.assoc_arguments(
            &[
                (map.clone(), span),
                (item.position_value(key.clone(), 0), span),
                (item.position_value(value.clone(), 1), span),
            ],
            span,
            true,
        )
    }

    fn collect_vector_transducer(
        &mut self,
        target: &Form,
        transducer: &Form,
        source: &Form,
        span: Span,
        env: &Env,
    ) -> Option<Value> {
        let Kind::List(form) = &transducer.kind else {
            return None;
        };
        let [operator, operands @ ..] = form.as_slice() else {
            return None;
        };
        let name = self.standard_core_name(operator, env)?;
        if name == "clojure.core/comp" {
            return self.collect_composed_transducers(target, operands, source, span, env);
        }
        let [callback] = operands else {
            return None;
        };
        let operation = match (&target.kind, name.as_str()) {
            (Kind::Vector(_), "clojure.core/take" | "clojure.core/drop") => {
                return Some(self.collect_vector_slice(&name, target, callback, source, env));
            }
            (Kind::Vector(items), "clojure.core/map") if items.is_empty() => VectorOperation::Map,
            (Kind::Vector(items), "clojure.core/map-indexed") if items.is_empty() => {
                VectorOperation::MapIndexed
            }
            (Kind::Vector(items), "clojure.core/filter" | "clojure.core/remove")
                if items.is_empty() =>
            {
                VectorOperation::Select {
                    predicate: callback,
                    keep_truthy: name == "clojure.core/filter",
                }
            }
            (Kind::Vector(items), "clojure.core/keep") if items.is_empty() => VectorOperation::Keep,
            (Kind::Vector(items), "clojure.core/keep-indexed") if items.is_empty() => {
                VectorOperation::KeepIndexed
            }
            (_, "clojure.core/map") if empty_map_destination(target) => VectorOperation::MapEntries,
            _ => return None,
        };
        Some(
            self.with_callback_choice(callback, env, |checker, selected, scope| {
                let operation = match operation {
                    VectorOperation::Select { keep_truthy, .. } => VectorOperation::Select {
                        predicate: selected,
                        keep_truthy,
                    },
                    operation => operation,
                };
                checker.collect_vector_using(selected, source, operation, span, scope)
            }),
        )
    }

    fn collect_vector_slice(
        &mut self,
        name: &str,
        target: &Form,
        count: &Form,
        source: &Form,
        env: &Env,
    ) -> Value {
        let destination = self.infer(target, env);
        let target_returns = !destination.stops_evaluation();
        let limit = self.infer_path(count, env, target_returns, false);
        let construction_returns = target_returns && !limit.stops_evaluation();
        let input = self.infer_path(source, env, construction_returns, false);
        if !construction_returns || input.stops_evaluation() {
            return Value::new(Type::Never);
        }
        let (Type::Tuple(prefix), Some(LiteralContainer::Vector(_))) =
            (&destination.known, &destination.literal_container)
        else {
            return self.unchecked_form(target.span, "into needs a proven ordinary vector target");
        };
        if input.known == Type::Nil {
            return destination;
        }
        let (Type::Tuple(items), Some(LiteralContainer::Vector(_))) =
            (&input.known, &input.literal_container)
        else {
            return self.unchecked_form(
                source.span,
                "into needs a proven ordinary vector or Nil source for this transducer",
            );
        };
        if items.is_empty() {
            return destination;
        }
        // The transducer tests its count when the source supplies its first item.
        let start = self.diagnostics.len();
        self.expect(&limit, &Type::Number, count.span, name);
        self.note_builtin_contract(start, name);
        if limit.known.compatibility(&Type::Number) == Compatibility::Mismatch {
            self.may_throw();
            return Value::new(Type::Never);
        }
        let decrements = if name == "clojure.core/take" {
            1
        } else {
            items.len() as i64
        };
        if let Some(count) = limit.known.exact_long_value()
            && count.checked_sub(decrements).is_none()
        {
            if limit.known.subtype_of(&Type::Integral(IntegerType::FIXED)) {
                self.arithmetic_exception();
                return Value::new(Type::Never);
            }
            self.may_throw();
        }

        let slice = SequenceSlice::new(name, &limit.known);
        if let Some(range) = slice.positions(items.len()) {
            let length = prefix.len() + range.len();
            let kept = range.map(|index| input.position_value(items[index].clone(), index));
            let contents = prefix
                .iter()
                .enumerate()
                .map(|(index, item)| destination.position_value(item.clone(), index))
                .chain(kept);
            let mut result = literal_vector_value(contents, length, true);
            if matches!(result.known, Type::Vector(_)) {
                result.narrow(Type::BoundedCollection(
                    Box::new(result.known.clone()),
                    LengthBounds::exact(length),
                ));
            }
            result.notes.clone_from(&input.notes);
            return result;
        }
        self.may_throw();
        let element = Type::union(prefix.iter().chain(items).cloned());
        let lengths = slice.lengths(LengthBounds::exact(items.len()));
        let lengths = LengthBounds {
            min: prefix.len() + lengths.min,
            max: lengths.max.map(|max| prefix.len() + max),
        };
        Value::with_notes(
            Type::BoundedCollection(Box::new(Type::Vector(Box::new(element))), lengths),
            input.notes,
        )
    }

    fn collect_vector_using(
        &mut self,
        callback: &Form,
        source: &Form,
        operation: VectorOperation<'_>,
        span: Span,
        env: &Env,
    ) -> Value {
        let callable = self.prepare_callable(callback, env);
        let input = self.infer_path(source, env, callable.returns(), false);
        let input = match input.known {
            Type::Never => {
                self.call_prepared(&callable, Vec::new(), span, env, false);
                return input;
            }
            Type::Nil => literal_vector_value(std::iter::empty(), 0, true),
            _ => input,
        };
        let sources = std::slice::from_ref(source);
        let start = self.diagnostics.len();
        if let Some(result) = self.transform_fixed_vectors(
            &callable,
            &[(input, source.span)],
            sources,
            operation,
            span,
            env,
        ) {
            self.explain_projected_arguments(start, sources);
            self.dedup_diagnostics(start);
            return result;
        }
        // A custom reducer can call this callback with different values. An
        // earlier ordinary visit cannot justify precise types for its body.
        self.withhold_callback_facts(&callable, env);
        self.call_prepared(&callable, Vec::new(), span, env, false);
        self.unchecked_form(
            source.span,
            "into needs a proven ordinary vector or Nil source for this transducer",
        )
    }

    pub(super) fn vector_transform(
        &mut self,
        xs: &[Form],
        span: Span,
        env: &Env,
        name: &str,
    ) -> Value {
        let filter = name == "clojure.core/filterv";
        if xs.len() < 3 || (filter && xs.len() != 3) {
            let inputs = if filter {
                "one collection"
            } else {
                "at least one collection"
            };
            self.error(
                "PNX2554",
                span,
                format!("{name} expects a callback and {inputs}"),
            );
            return Value::new(Type::Unknown);
        }

        let callback = &xs[1];
        self.with_callback_choice(callback, env, |checker, selected, scope| {
            checker.vector_transform_using(xs, selected, span, scope, name)
        })
    }

    fn vector_transform_using(
        &mut self,
        xs: &[Form],
        callback: &Form,
        span: Span,
        env: &Env,
        name: &str,
    ) -> Value {
        let filter = name == "clojure.core/filterv";
        let collections = &xs[2..];
        let callable = self.prepare_callable(callback, env);
        let inputs: Vec<_> = self
            .eval_args(collections, env, callable.returns())
            .collect();
        if !call_returns(&inputs) {
            self.call_prepared(&callable, Vec::new(), span, env, false);
            return Value::new(Type::Never);
        }
        let partial = self.partial_scope.is_some();
        let checked_callback = !partial
            || matches!(&callable.kind, Callable::Value(value)
                if matches!(value.known, Type::Function(_))
                    && value.contract.as_ref().is_some_and(|origin| origin.kind == ContractKind::Extern));
        if checked_callback
            && self
                .model
                .can_use_standard_core(xs[0].symbol().unwrap(), self.globals)
        {
            let start = self.diagnostics.len();
            let operation = if filter {
                VectorOperation::Select {
                    predicate: callback,
                    keep_truthy: true,
                }
            } else {
                VectorOperation::Map
            };
            if let Some(result) =
                self.transform_fixed_vectors(&callable, &inputs, collections, operation, span, env)
            {
                self.explain_projected_arguments(start, collections);
                self.dedup_diagnostics(start);
                return result;
            }
        }
        if partial {
            // Operand expressions were evaluated eagerly. Only the fixed walk
            // above proves that mapv actually calls the extern on these items.
            return Value::new(Type::Unknown);
        }
        if let Some((_, source)) = inputs
            .iter()
            .find(|(input, _)| input.unproven_tuple_traversal())
        {
            self.withhold_callback_facts(&callable, env);
            self.call_prepared(&callable, Vec::new(), span, env, false);
            self.unchecked_tuple_traversal(name, *source);
            return Value::new(Type::Vector(Box::new(Type::Unknown)));
        }
        let nonempty = inputs
            .iter()
            .all(|(value, _)| collection_emptiness(&value.known) == Some(Type::Bool(false)));
        let collection_findings = self.diagnostics.len();
        let args: Vec<_> = inputs
            .into_iter()
            .map(|(input, span)| (self.collection_element(input, span, name), span))
            .collect();
        let invoked = args.iter().all(|(element, _)| element.known != Type::Never);
        let filtered = filter.then(|| args[0].0.known.clone());
        let start = self.diagnostics.len();
        let result = self.call_prepared(&callable, args, span, env, invoked);
        if collection_findings < start {
            let mut callback_findings = self.diagnostics.split_off(start);
            callback_findings.retain(|finding| {
                finding.code != "PNX9001"
                    || finding.severity != "warning"
                    || !self.diagnostics[collection_findings..]
                        .iter()
                        .any(|collection| {
                            collection.code == "PNX9001" && collection.span == finding.span
                        })
            });
            self.diagnostics.extend(callback_findings);
        }
        self.explain_projected_arguments(start, collections);
        if invoked && nonempty && result.known == Type::Never {
            return result;
        }
        let element = match filtered {
            _ if !invoked => Type::Never,
            Some(_) if result.known.truthy() == Type::Never => Type::Never,
            Some(element) => self.filtered_element(element, callback, env, true),
            None => result.known,
        };
        Value::new(Type::Vector(Box::new(element)))
    }

    pub(super) fn transform_fixed_vectors(
        &mut self,
        callable: &PreparedCallable<'_, '_>,
        inputs: &[(Value, Span)],
        collections: &[Form],
        operation: VectorOperation<'_>,
        span: Span,
        env: &Env,
    ) -> Option<Value> {
        let vectors = inputs
            .iter()
            .zip(collections)
            .map(|((input, _), form)| {
                // s/tuple observes count and nth. A custom vector can expose
                // different elements via seq or IReduceInit.
                let (Type::Tuple(items), Some(container @ LiteralContainer::Vector(_))) =
                    (&input.known, &input.literal_container)
                else {
                    return None;
                };
                Some(FixedVector {
                    items,
                    notes: &input.notes,
                    container,
                    span: form.span,
                    literal: form.vector().filter(|forms| forms.len() == items.len()),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        // All operands are already evaluated. A zip of these finite vectors
        // visits one position at a time and ends at the shortest input.
        let count = vectors
            .iter()
            .map(|vector| vector.items.len())
            .min()
            .unwrap();
        if !self.path_reachable {
            return Some(self.call_prepared(callable, Vec::new(), span, env, false));
        }
        if count == 0 {
            self.call_prepared(callable, Vec::new(), span, env, false);
        }
        let check_arguments = matches!(&callable.kind, Callable::Value(value)
            if matches!(value.known, Type::Function(_) | Type::Union(_)))
            && vectors.iter().any(|vector| vector.literal.is_some());
        let argument_count = vectors.len() + usize::from(operation.indexed());
        let mut projected = check_arguments.then(|| Vec::with_capacity(argument_count));
        let mut output = Vec::with_capacity(count);
        let mut map = matches!(operation, VectorOperation::MapEntries).then(empty_map_value);
        let mut exact_positions = true;
        for index in 0..count {
            if self.vector_transform_steps >= MAX_VECTOR_TRANSFORM_STEPS {
                self.type_query = None;
                self.call_prepared(callable, Vec::new(), span, env, false);
                return Some(self.unchecked_form(
                    span,
                    &format!("Vector callback step analysis limit ({MAX_VECTOR_TRANSFORM_STEPS}) exceeded"),
                ));
            }
            self.vector_transform_steps += 1;
            if let Some(projected) = &mut projected {
                projected.clear();
            }
            let mut args = Vec::with_capacity(argument_count);
            if operation.indexed() {
                let ordinal = i32::try_from(index).expect("vector callback step limit");
                args.push((Value::new(Type::Integer(ordinal)), callable.span));
                if let Some(projected) = &mut projected {
                    projected.push(None);
                }
            }
            args.extend(vectors.iter().map(|vector| {
                let mut value =
                    Value::with_notes(vector.items[index].clone(), vector.notes.to_vec());
                value.literal_container = vector.container.position_child(index).cloned();
                let form = vector.literal.map(|forms| &forms[index]);
                if let Some(projected) = &mut projected {
                    projected.push(form);
                }
                let span = form.map_or(vector.span, |form| form.span);
                (value, span)
            }));
            let selection = match operation {
                VectorOperation::Select {
                    predicate,
                    keep_truthy,
                } => Some((predicate, keep_truthy, args[0].0.clone())),
                _ => None,
            };
            let forms = projected
                .as_deref()
                .map_or(ArgumentForms::Unavailable, ArgumentForms::Projected);
            let mut result = self.call_prepared_with_forms(callable, args, forms, span, env, true);
            if result.known == Type::Never {
                return Some(result);
            }
            if let Some(map) = map.as_mut() {
                let updated = self.append_map_entry(map, &result, callable.span, None);
                if updated.stops_evaluation() || updated.known == Type::Unknown {
                    return Some(updated);
                }
                *map = updated;
                continue;
            }
            if let Some((predicate, keep_truthy, mut item)) = selection {
                let (may_keep, may_drop) = selection_possibilities(&result.known, keep_truthy);
                if !may_keep {
                    continue;
                }
                exact_positions &= !may_drop;
                let kept = self.filtered_element(item.known.clone(), predicate, env, keep_truthy);
                item.narrow(kept);
                output.push(item);
            } else {
                if operation.removes_nil() && nil_part(&result.known) != Type::Never {
                    let kept = narrow_by_type(&result.known, &Type::Nil, false);
                    if kept == Type::Never {
                        continue;
                    }
                    exact_positions = false;
                    result.narrow(kept);
                }
                output.push(result);
            }
        }
        if let Some(map) = map {
            return Some(map);
        }
        let count = output.len();
        Some(if exact_positions {
            literal_vector_value(output.into_iter(), count, true)
        } else {
            let element = Type::union(output.into_iter().map(|item| item.known));
            Value::new(Type::Vector(Box::new(element)))
        })
    }

    fn explain_projected_arguments(&mut self, start: usize, collections: &[Form]) {
        for diagnostic in &mut self.diagnostics[start..] {
            if diagnostic.code == "PNX2322"
                && collections.iter().any(|form| diagnostic.span == form.span)
            {
                diagnostic.suggestions.clear();
                diagnostic.help = Some(
                    "Use a callback that accepts these elements or convert the collection's elements before this call."
                        .into(),
                );
            }
        }
    }

    fn collection_element(&mut self, collection: Value, span: Span, name: &str) -> Value {
        if iteration_may_throw(&collection.known) {
            self.may_throw();
        }
        match element_type(collection.known) {
            Ok(element) => Value::with_notes(element, collection.notes),
            Err(CollectionError::OpenMap) => self.unchecked_form(
                span,
                &format!("{name} cannot infer entry types for an open map"),
            ),
            Err(CollectionError::NotSeqable) => {
                self.illegal_argument();
                self.error(
                    "PNX2322",
                    span,
                    format!("{name} expects a seqable collection, got {}", collection.ty),
                );
                Value::new(Type::Unknown)
            }
        }
    }

    pub(super) fn filtered_element(
        &self,
        element: Type,
        callback: &Form,
        env: &Env,
        truth: bool,
    ) -> Type {
        let Some(name) = self.standard_core_name(callback, env) else {
            return element;
        };
        match name.as_str() {
            "clojure.core/some?" | "clojure.core/nil?" => {
                if truth == (name == "clojure.core/nil?") {
                    nil_part(&element)
                } else {
                    element.without_nil()
                }
            }
            "clojure.core/empty?" => narrow_emptiness(&element, truth),
            "clojure.core/not-empty" => narrow_seq_emptiness(&element, !truth),
            "clojure.core/identity" if truth => element.truthy(),
            "clojure.core/identity" => element.falsey(),
            "clojure.core/map?" => narrow_map_predicate(&element, truth),
            "clojure.core/vector?" => narrow_vector_predicate(&element, truth),
            _ => match predicate_type(&name) {
                Some(wanted) => narrow_scalar_predicate(&element, &wanted, truth),
                None => element,
            },
        }
    }
}

fn shuffle_collection_element(source: &Type) -> Option<Type> {
    match source {
        Type::BoundedCollection(collection, _) => shuffle_collection_element(collection),
        Type::Union(parts) => parts
            .iter()
            .map(shuffle_collection_element)
            .collect::<Option<Vec<_>>>()
            .map(Type::union),
        Type::Tuple(_)
        | Type::Vector(_)
        | Type::SeqTuple(_)
        | Type::Seq(_)
        | Type::ListTuple(_)
        | Type::List(_)
        | Type::MapEntry(_)
        | Type::Set(_) => element_type(source.clone()).ok(),
        _ => None,
    }
}

fn shuffled_vector(element: Type, lengths: LengthBounds) -> Type {
    if lengths.max == Some(lengths.min) && lengths.min <= MAX_TUPLE_ITEMS {
        return Type::Tuple(vec![element; lengths.min].into_boxed_slice());
    }
    if lengths == LengthBounds::UNBOUNDED {
        return Type::Vector(Box::new(element));
    }
    Type::BoundedCollection(Box::new(Type::Vector(Box::new(element))), lengths)
}

pub(in crate::checker) enum CollectionError {
    OpenMap,
    NotSeqable,
}

pub(in crate::checker) fn element_type(collection: Type) -> Result<Type, CollectionError> {
    match collection {
        Type::BoundedCollection(collection, _) => element_type(*collection),
        Type::Vector(element) | Type::Set(element) | Type::Seq(element) | Type::List(element) => {
            Ok(*element)
        }
        Type::Parameter(parameter) if parameter.upper.as_ref() == Some(&Type::String) => {
            Ok(Type::Character)
        }
        Type::Nil | Type::Never => Ok(Type::Never),
        Type::Str(string) if string.is_empty() => Ok(Type::Never),
        Type::String | Type::Str(_) => Ok(Type::Character),
        Type::Any | Type::Unknown => Ok(collection),
        Type::SpecCollection(element) => Ok(*element),
        Type::Union(parts) => parts
            .into_iter()
            .map(element_type)
            .collect::<Result<Vec<_>, _>>()
            .map(Type::union),
        Type::Map(map) => map.into_entry_type().ok_or(CollectionError::OpenMap),
        Type::MapEntry(items) => Ok(Type::union(*items)),
        Type::Tuple(items) | Type::SeqTuple(items) | Type::ListTuple(items) => {
            Ok(Type::union(items.into_vec()))
        }
        _ => Err(CollectionError::NotSeqable),
    }
}
