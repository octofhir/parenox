//! Strict indexing through clojure.core/nth and vector invocation.
use super::super::{Checker, Env, LiteralContainer, Value, literal_vector_value};
use super::arrays::{array_indices_in_bounds, boxed_array_element, stable_array_index_bounds};
use super::{WrittenBuiltin, call_returns};
use crate::reader::{Form, Span};
use crate::types::{IndexedItem, IndexedRange, IntegerRange, IntegerType, JvmArrayClass, Type};
use crate::{ContractOrigin, Diagnostic};

#[derive(Clone, Copy)]
enum IndexedAccess {
    Nth,
    VectorCall,
}

#[derive(Default)]
struct IndexOverflow {
    int: bool,
    long: bool,
}

impl IndexOverflow {
    fn proven(index: &Type) -> Option<Self> {
        match index {
            Type::Integral(integer) if index.has_stable_integer_conversion() => match integer.range
            {
                IntegerRange::ExactLong(_) | IntegerRange::OutsideInt32 => Some(Self {
                    int: true,
                    long: false,
                }),
                IntegerRange::OutsideInt64 => Some(Self {
                    int: false,
                    long: true,
                }),
                _ => None,
            },
            Type::Parameter(parameter) => Self::proven(parameter.upper.as_ref()?),
            Type::Union(parts) => parts.iter().try_fold(Self::default(), |mut result, part| {
                let member = Self::proven(part)?;
                result.int |= member.int;
                result.long |= member.long;
                Some(result)
            }),
            _ => None,
        }
    }

    fn record(self, checker: &mut Checker<'_>) {
        if self.int {
            checker.arithmetic_exception();
        }
        if self.long {
            checker.illegal_argument();
        }
    }
}

pub(in crate::checker) fn ordinary_vector(value: &Value) -> bool {
    let all_vectors = match &value.known {
        Type::Union(parts) => parts.iter().all(Type::is_vector),
        ty => ty.is_vector(),
    };
    all_vectors
        && matches!(
            value.literal_container,
            Some(
                LiteralContainer::Vector(_)
                    | LiteralContainer::NonemptyVector
                    | LiteralContainer::VectorOrList
            )
        )
}

fn project_vector(
    vector: &Type,
    index: &Type,
    positions: fn(&Type) -> Option<(i32, i32)>,
    project: &mut impl FnMut(&Type, IndexedRange) -> Type,
) -> Option<Type> {
    if index == &Type::Never {
        return Some(Type::Never);
    }
    if let Type::Union(parts) = index {
        let items = parts
            .iter()
            .map(|index| project_vector(vector, index, positions, project))
            .collect::<Option<Vec<_>>>()?;
        return Some(Type::union(items));
    }
    let (min, max) = positions(index)?;
    let parts = match vector {
        Type::Union(parts) => parts.as_slice(),
        ty => std::slice::from_ref(ty),
    };
    let items = parts
        .iter()
        .map(|part| Some(project(index, part.vector_range(min, max)?)))
        .collect::<Option<Vec<_>>>()?;
    Some(Type::union(items))
}

#[derive(Default)]
pub(in crate::checker) struct IndexFailures {
    out_of_bounds: bool,
    wrong_class: bool,
}

impl IndexFailures {
    pub(in crate::checker) fn may_miss(&self) -> bool {
        self.out_of_bounds || self.wrong_class
    }
}

fn index_without_nil(index: &Type) -> Option<Type> {
    match index {
        Type::Nil => Some(Type::Never),
        Type::Union(parts) if parts.contains(&Type::Nil) => Some(index.without_nil()),
        _ => None,
    }
}

pub(in crate::checker) fn project_associative_index(
    vector: &Type,
    index: &Type,
    position_proven: bool,
    mut project: impl FnMut(&Type, Type) -> Type,
) -> Option<(Type, IndexFailures)> {
    let non_nil = index_without_nil(index);
    let mut failures = IndexFailures {
        wrong_class: !position_proven && non_nil.is_some(),
        ..IndexFailures::default()
    };
    let projected = project_vector(
        vector,
        non_nil.as_ref().unwrap_or(index),
        Type::associative_index_bounds,
        &mut |key, range| {
            failures.out_of_bounds |=
                !position_proven && !matches!(range, IndexedRange::Present(_));
            failures.wrong_class |= (!position_proven || !matches!(range, IndexedRange::Absent))
                && key.may_be_byte_or_short();
            match range {
                IndexedRange::Present(item) | IndexedRange::Optional(item) => project(key, item),
                IndexedRange::Absent => Type::Never,
            }
        },
    )?;
    Some((projected, failures))
}

fn member_index_without_nil(
    vector: &Value,
    index: &Type,
    written: Option<WrittenBuiltin<'_>>,
) -> Option<Type> {
    let call = written?;
    if !ordinary_vector(vector)
        || call
            .env
            .vector_membership(&call.operands[0], &call.operands[1])
            != Some(true)
    {
        return None;
    }
    index_without_nil(index)
}

fn project_proven_nth(vector: &Type, index: &Type, call: WrittenBuiltin<'_>) -> Option<Type> {
    if !call
        .env
        .has_index_check(&call.operands[0], &call.operands[1])
    {
        return None;
    }
    // Membership proves the converted position. nth can reuse that position
    // only for the remaining keys that already fit a JVM int.
    project_vector(
        vector,
        index,
        Type::integer_i32_bounds,
        &mut |_, range| match range {
            IndexedRange::Present(item) | IndexedRange::Optional(item) => item,
            IndexedRange::Absent => Type::Never,
        },
    )
}

fn vector_call_result(vector: &Value, key: &Type, ty: Type) -> Value {
    let mut result = Value::new(ty);
    result.literal_container = key
        .associative_index()
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| vector.literal_container.as_ref()?.position_child(index))
        .filter(|child| child.matches_type(&result.known))
        .cloned();
    result
}

impl IndexedAccess {
    fn name(self) -> &'static str {
        match self {
            Self::Nth => "clojure.core/nth",
            Self::VectorCall => "Vector invocation",
        }
    }

    fn index(self, key: &Type) -> Option<i32> {
        match self {
            Self::Nth => key.exact_integer_value(),
            Self::VectorCall => key.associative_index(),
        }
    }

    fn bounds_help(self) -> &'static str {
        match self {
            Self::Nth => "Use an in-range index or pass a fallback as the third argument.",
            Self::VectorCall => "Use an in-range integer index.",
        }
    }
}

impl Checker<'_> {
    pub(super) fn direct_nth_with_fallback(
        &mut self,
        call: WrittenBuiltin<'_>,
        span: Span,
    ) -> Value {
        let default = &call.operands[2];
        let mut args = self.typed_args(&call.operands[..2], call.env);
        let ready = self.path_reachable && call_returns(&args);
        let (key, key_span) = &args[1];
        let member = member_index_without_nil(&args[0].0, &key.known, Some(call));
        let index = member.as_ref().unwrap_or(&key.known);
        // The inlined RT.nth receives a primitive int. Its conversion
        // precedes evaluation of the last argument.
        let overflow = ready && self.reject_nth_overflow(index, *key_span);
        let fallback = self.infer_path(default, call.env, ready && !overflow, false);
        if overflow {
            return Value::new(Type::Never);
        }
        if ready
            && fallback.stops_evaluation()
            && let Type::Union(parts) = index
        {
            for part in parts {
                if let Some(overflow) = IndexOverflow::proven(part) {
                    overflow.record(self);
                }
            }
        }
        args.push((fallback, default.span));
        self.builtin("clojure.core/nth", &args, span, Some(call))
    }

    pub(super) fn ordinary_vector_call(
        &mut self,
        vector: &Value,
        head: &Form,
        written: &[Form],
        args: &[(Value, Span)],
        env: &Env,
    ) -> Option<Value> {
        let ([index], [(key, key_span)]) = (written, args) else {
            return None;
        };
        if !self.path_reachable
            || !env.reachable()
            || self.partial_scope.is_some()
            || !ordinary_vector(vector)
            || vector.stops_evaluation()
            || key.stops_evaluation()
        {
            return None;
        }
        let position_proven = env.has_index_check(head, index);
        let nullable = matches!(&key.known, Type::Union(parts) if parts.contains(&Type::Nil));
        if !position_proven
            && ((key.known.is_vector_lookup_key() && !nullable)
                || !key.known.is_stable_vector_key())
        {
            return None;
        }
        let (ty, failures) =
            project_associative_index(&vector.known, &key.known, position_proven, |_, item| item)?;
        if self.lookup_presence(head, index, env) != Some(true) {
            if failures.out_of_bounds {
                self.index_out_of_bounds();
            }
            if failures.wrong_class {
                self.illegal_argument();
            }
        }
        if failures.out_of_bounds && vector.known.length_bounds().max == Some(0) {
            let mut diagnostic = Diagnostic::new(
                "PNX2801",
                *key_span,
                "Vector invocation cannot read an element from an empty vector",
            );
            diagnostic.help = Some("Use a non-empty vector and an in-range integer index.".into());
            self.diagnostics.push(diagnostic);
        }
        Some(vector_call_result(vector, &key.known, ty))
    }

    pub(super) fn nth(
        &mut self,
        args: &[(Value, Span)],
        written: Option<WrittenBuiltin<'_>>,
    ) -> Value {
        let (collection, collection_span) = &args[0];
        let (key, key_span) = &args[1];
        let fallback = args.get(2).map(|(value, _)| value);
        let member = member_index_without_nil(collection, &key.known, written);
        let key_type = member.as_ref().unwrap_or(&key.known);
        if self.reject_nth_overflow(key_type, *key_span) {
            return Value::new(Type::Never);
        }
        let index = key_type.exact_integer_value();
        if self.partial_scope.is_none()
            && ordinary_vector(collection)
            && let Some(call) = written
            && let Some(item) = project_proven_nth(&collection.known, key_type, call)
        {
            return Value::new(item);
        }
        let bounded = key_type.integer_i32_bounds().is_some();
        let array = matches!(collection.known, Type::JvmArray(_));
        let length = collection.known_array_length();
        if !array && (index.is_some() || !bounded || !ordinary_vector(collection)) {
            self.may_throw();
        }
        let proof = match (&collection.known, &collection.literal_container) {
            (Type::Tuple(items), Some(vector @ LiteralContainer::Vector(_))) => {
                Some((items, vector))
            }
            _ => None,
        };
        if !array
            && self.partial_scope.is_some()
            && (!bounded || (proof.is_none() && collection.known != Type::Nil))
        {
            return Value::new(Type::Unknown);
        }
        let mut result = Value::new(self.nth_value(
            (&collection.known, *collection_span, length),
            (key_type, *key_span),
            fallback.map(|value| &value.known),
            IndexedAccess::Nth,
        ));
        let fallback_proof = || fallback.and_then(|value| value.literal_container.as_ref());
        let selected = match (index, proof) {
            (Some(_), _) if collection.known == Type::Nil => fallback_proof(),
            (Some(index), Some((items, vector))) => match usize::try_from(index) {
                Ok(index) if index < items.len() => vector.position_child(index),
                _ => fallback_proof(),
            },
            _ if array
                && stable_array_index_bounds(key_type).is_some_and(|bounds| {
                    array_indices_in_bounds(Some(bounds), length) == Some(false)
                }) =>
            {
                fallback_proof()
            }
            _ => None,
        };
        result.literal_container = selected.cloned();
        result
    }

    fn reject_nth_overflow(&mut self, key: &Type, span: Span) -> bool {
        let Some(overflow) = IndexOverflow::proven(key) else {
            return false;
        };
        overflow.record(self);
        let description = key.exact_long_value().map_or_else(
            || format!("Index of type {key}"),
            |index| format!("Index {index}"),
        );
        let mut diagnostic = Diagnostic::new(
            "PNX2801",
            span,
            format!("{description} is outside the JVM int range"),
        );
        diagnostic.help = Some(
            "Use a JVM int index. nth converts the index before it can return a fallback.".into(),
        );
        diagnostic.contract = Some(ContractOrigin::builtin("clojure.core/nth"));
        self.diagnostics.push(diagnostic);
        true
    }

    pub(super) fn subvec(&mut self, args: &[(Value, Span)]) -> Value {
        let (source, source_span) = &args[0];
        let (Type::Tuple(items), Some(vector @ LiteralContainer::Vector(_))) =
            (&source.known, &source.literal_container)
        else {
            return self.unchecked_form(*source_span, "subvec needs a proven ordinary vector");
        };
        let (start, start_span) = &args[1];
        let Some(start) = start.known.exact_integer_value() else {
            return self.unchecked_form(*start_span, "subvec needs a known i32 start index");
        };
        let length = items.len() as i32;
        let mut end = length;
        let mut end_span = *start_span;
        if let Some((bound, span)) = args.get(2) {
            let Some(index) = bound.known.exact_integer_value() else {
                return self.unchecked_form(*span, "subvec needs a known i32 end index");
            };
            end = index;
            end_span = *span;
        }

        let invalid = if !(0..=length).contains(&start) {
            Some(*start_span)
        } else if end < start || end > length {
            Some(end_span)
        } else {
            None
        };
        if let Some(span) = invalid {
            let mut diagnostic = Diagnostic::new(
                "PNX2801",
                span,
                format!("Slice {start}..{end} is out of bounds for a vector of length {length}"),
            );
            diagnostic.help = Some(
                "Keep both indices within the vector and put the start before or at the end."
                    .into(),
            );
            self.diagnostics.push(diagnostic);
            self.index_out_of_bounds();
            return Value::new(Type::Never);
        }

        let start = start as usize;
        let selected = &items[start..end as usize];
        let contents = selected.iter().enumerate().map(|(offset, item)| {
            let mut value = Value::new(item.clone());
            value.literal_container = vector.position_child(start + offset).cloned();
            value
        });
        let mut result = literal_vector_value(contents, selected.len(), true);
        result.notes.clone_from(&source.notes);
        result
    }

    pub(super) fn vector_call(
        &mut self,
        vector: &Value,
        head: Span,
        args: &[(Value, Span)],
        span: Span,
    ) -> Value {
        let [(key, key_span)] = args else {
            self.error(
                "PNX2554",
                span,
                format!("Vector invocation expects 1 argument, got {}", args.len()),
            );
            return Value::new(Type::Unknown);
        };
        let ty = self.nth_value(
            (&vector.known, head, None),
            (&key.known, *key_span),
            None,
            IndexedAccess::VectorCall,
        );
        vector_call_result(vector, &key.known, ty)
    }

    fn nth_value(
        &mut self,
        collection: (&Type, Span, Option<usize>),
        key: (&Type, Span),
        fallback: Option<&Type>,
        access: IndexedAccess,
    ) -> Type {
        if matches!(access, IndexedAccess::Nth)
            && let Some(overflow) = IndexOverflow::proven(key.0)
        {
            // This alternative cannot return. Report an error only if the
            // complete input type fails the index conversion.
            overflow.record(self);
            return Type::Never;
        }
        if let Some(index) = access.index(key.0) {
            if matches!(access, IndexedAccess::VectorCall) && key.0.may_be_byte_or_short() {
                self.illegal_argument();
            }
            return self.nth_at(collection, (index, key.1), fallback, access);
        }
        if let Some((min, max)) = key.0.integer_i32_bounds() {
            match collection.0 {
                Type::Nil if matches!(access, IndexedAccess::Nth) => {
                    return fallback.cloned().unwrap_or(Type::Nil);
                }
                Type::Union(parts) => {
                    return Type::union(parts.iter().map(|part| {
                        self.nth_value((part, collection.1, collection.2), key, fallback, access)
                    }));
                }
                Type::JvmArray(class)
                    if matches!(access, IndexedAccess::Nth)
                        && key.0.has_stable_integer_conversion() =>
                {
                    return self.read_array_at(
                        *class,
                        collection.2,
                        Some((min, max)),
                        key.1,
                        fallback,
                    );
                }
                vector => {
                    if let Some(item) = vector.vector_range(min, max) {
                        if matches!(access, IndexedAccess::VectorCall)
                            && key.0.may_be_byte_or_short()
                        {
                            self.illegal_argument();
                        }
                        return self.read_vector_range(
                            vector,
                            item,
                            (min, max),
                            key.1,
                            fallback,
                            access,
                        );
                    }
                }
            }
        }
        if let (IndexedAccess::Nth, Type::JvmArray(class)) = (access, collection.0) {
            match key.0 {
                Type::Integral(_) => {
                    if !key.0.subtype_of(&Type::Integral(IntegerType::INT32)) {
                        self.arithmetic_exception();
                    }
                    return self.read_array_at(*class, collection.2, None, key.1, fallback);
                }
                Type::Union(_) => {}
                _ => self.may_throw(),
            }
        }
        match key.0 {
            Type::Never | Type::Unknown => key.0.clone(),
            Type::Any => {
                self.may_throw();
                Type::Unknown
            }
            Type::Union(parts) => Type::union(
                parts
                    .iter()
                    .map(|part| self.nth_value(collection, (part, key.1), fallback, access)),
            ),
            Type::NonIntegral if matches!(access, IndexedAccess::VectorCall) => {
                self.invalid_index(key, access)
            }
            Type::Number | Type::Integral(_) if matches!(access, IndexedAccess::VectorCall) => {
                self.unsupported(
                    key.1,
                    "Vector invocation analysis needs a known integer index",
                )
                .known
            }
            Type::Number | Type::Integral(_) | Type::NonIntegral => {
                self.unsupported(
                    key.1,
                    "nth analysis requires a known integer index in the i32 range",
                )
                .known
            }
            _ => self.invalid_index(key, access),
        }
    }

    fn invalid_index(&mut self, key: (&Type, Span), access: IndexedAccess) -> Type {
        let expected = match access {
            IndexedAccess::Nth => "Number",
            IndexedAccess::VectorCall => "Integer",
        };
        self.diagnostics.push(Diagnostic::type_mismatch(
            key.1,
            &format!("{} index", access.name()),
            expected.into(),
            key.0.inferred().to_string(),
        ));
        Type::Unknown
    }

    fn read_vector_range(
        &mut self,
        vector: &Type,
        item: IndexedRange,
        (min, max): (i32, i32),
        span: Span,
        fallback: Option<&Type>,
        access: IndexedAccess,
    ) -> Type {
        match item {
            IndexedRange::Present(item) => item,
            IndexedRange::Optional(item) => match fallback {
                Some(fallback) => Type::union([item, fallback.clone()]),
                None => {
                    self.index_out_of_bounds();
                    item
                }
            },
            IndexedRange::Absent => {
                if let Some(fallback) = fallback {
                    return fallback.clone();
                }
                self.index_out_of_bounds();
                let length = vector.length_bounds();
                let context = match length.max {
                    Some(max) if max == length.min => format!("a vector of length {max}"),
                    Some(max) => format!("a vector of length at most {max}"),
                    None => "this vector".into(),
                };
                let mut diagnostic = Diagnostic::new(
                    "PNX2801",
                    span,
                    format!("Index range {min}..={max} is out of bounds for {context}"),
                );
                diagnostic.help = Some(access.bounds_help().into());
                self.diagnostics.push(diagnostic);
                Type::Never
            }
        }
    }

    fn nth_at(
        &mut self,
        collection: (&Type, Span, Option<usize>),
        index: (i32, Span),
        fallback: Option<&Type>,
        access: IndexedAccess,
    ) -> Type {
        let (ty, span, length) = collection;
        match ty {
            Type::Nil => return fallback.cloned().unwrap_or(Type::Nil),
            Type::Never | Type::Unknown => return ty.clone(),
            Type::Any => {
                self.may_throw();
                return Type::Unknown;
            }
            Type::Union(parts) => {
                return Type::union(
                    parts
                        .iter()
                        .map(|part| self.nth_at((part, span, length), index, fallback, access)),
                );
            }
            Type::JvmArray(class) if matches!(access, IndexedAccess::Nth) => {
                return self.read_array_at(
                    *class,
                    length,
                    Some((index.0, index.0)),
                    index.1,
                    fallback,
                );
            }
            _ => {}
        }
        let Some(item) = ty.nth_item(index.0) else {
            self.diagnostics.push(Diagnostic::type_mismatch(
                span,
                "clojure.core/nth",
                "Vector | Seq | String | JVM array | Nil".into(),
                ty.inferred().to_string(),
            ));
            return Type::Unknown;
        };
        match item {
            IndexedItem::Present(item) => item.clone(),
            IndexedItem::PresentChar(value) => Type::Char(value),
            IndexedItem::Optional(item) => fallback.map_or_else(
                || item.clone(),
                |default| Type::union([item.clone(), default.clone()]),
            ),
            IndexedItem::Absent(length) => {
                if let Some(default) = fallback {
                    return default.clone();
                }
                let message = match length {
                    Some(length) => format!(
                        "Index {} is out of bounds for a collection of length {length}",
                        index.0
                    ),
                    None => {
                        let operation = match access {
                            IndexedAccess::Nth => "nth",
                            IndexedAccess::VectorCall => "vector invocation",
                        };
                        format!(
                            "Index {} is negative; {operation} requires a nonnegative index",
                            index.0
                        )
                    }
                };
                let mut diagnostic = Diagnostic::new("PNX2801", index.1, message);
                diagnostic.help = Some(access.bounds_help().into());
                self.diagnostics.push(diagnostic);
                Type::Never
            }
        }
    }

    pub(super) fn read_array_at(
        &mut self,
        class: JvmArrayClass,
        length: Option<usize>,
        indices: Option<(i32, i32)>,
        span: Span,
        fallback: Option<&Type>,
    ) -> Type {
        let in_bounds = array_indices_in_bounds(indices, length);
        if in_bounds == Some(false) {
            if let Some(default) = fallback {
                return default.clone();
            }
            self.array_index_out_of_bounds();
            let message = match (indices, length) {
                (Some((index, last)), Some(length)) if index == last => {
                    format!("Index {index} is out of bounds for a JVM array of length {length}")
                }
                (Some((index, last)), None) if index == last => {
                    format!("Index {index} is out of bounds for a JVM array")
                }
                (Some((min, max)), Some(length)) => {
                    format!(
                        "Indices {min}..={max} are out of bounds for a JVM array of length {length}"
                    )
                }
                (Some((min, max)), None) => {
                    format!("Indices {min}..={max} are out of bounds for a JVM array")
                }
                (None, _) => "Cannot index an empty JVM array".into(),
            };
            self.error("PNX2801", span, message);
            return Type::Never;
        }
        let element = boxed_array_element(class);
        if in_bounds == Some(true) {
            element
        } else if let Some(default) = fallback {
            Type::union([element, default.clone()])
        } else {
            self.array_index_out_of_bounds();
            element
        }
    }
}
