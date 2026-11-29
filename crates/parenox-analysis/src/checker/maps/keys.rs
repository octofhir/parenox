//! Lookup and presence for keys supplied as expressions.
use std::sync::Arc;

use super::super::{
    Checker, Env, LiteralContainer, Value,
    calls::{WrittenBuiltin, call_returns, ordinary_vector, project_associative_index},
    flow::has_closed_scalar_class,
    model::DeclaredValue,
};
use super::{
    Lookup, key_presence, literal_key_type, narrow_key_presence, scalar_without_lookup,
    vector_lookup_target,
};
use crate::reader::{Form, Kind, Span};
use crate::types::{ExtraFields, IndexedItem, IndexedRange, Type};
use crate::{ContractOrigin, Diagnostic};

#[derive(Default)]
struct EntryAccess {
    rejected: bool,
    unchecked: bool,
}

pub(super) struct VectorLookup {
    pub(super) found: Type,
    pub(super) may_miss: bool,
}

impl VectorLookup {
    pub(super) fn or(self, default: Type, presence: Option<bool>) -> Type {
        match presence {
            Some(false) => default,
            None if self.may_miss => Type::union([self.found, default]),
            _ => self.found,
        }
    }
}

impl Checker<'_> {
    pub(super) fn ordinary_vector_lookup(
        &self,
        (target, index): (&Value, &Type),
        (target_form, index_form): (&Form, &Form),
        operator: &str,
        env: &Env,
        project: impl FnMut(&Type, Type) -> Type,
    ) -> Option<VectorLookup> {
        if self.partial_scope.is_some() || !ordinary_vector(target) {
            return None;
        }
        let position_proven = env.has_index_check(target_form, index_form);
        if (!position_proven && (index.is_vector_lookup_key() || !index.is_stable_vector_key()))
            || !self.model.can_use_standard_core(operator, self.globals)
        {
            return None;
        }
        // The ordinary exact lookup can also retain the child's provenance.
        if index.associative_index().is_some() && matches!(target.known, Type::Tuple(_)) {
            return None;
        }
        let (found, failures) =
            project_associative_index(&target.known, index, position_proven, project)?;
        Some(VectorLookup {
            found,
            may_miss: failures.may_miss(),
        })
    }

    pub(in crate::checker) fn map_entry_item(
        &mut self,
        name: &str,
        (entry, span): &(Value, Span),
    ) -> Value {
        let index = usize::from(name == "clojure.core/val");
        let mut access = EntryAccess::default();
        let item = self.map_entry_item_type(
            &entry.known,
            entry.literal_container.as_ref(),
            index,
            &mut access,
        );
        if access.unchecked {
            let mut diagnostic = Diagnostic::analysis_gap(
                "PNX9001",
                *span,
                format!(
                    "Argument 1 of {name}: cannot verify {} against java.util.Map.Entry",
                    entry.ty
                ),
            );
            diagnostic.contract = Some(ContractOrigin::builtin(name));
            self.diagnostics.push(diagnostic);
            return Value::new(Type::Unknown);
        }
        if access.rejected {
            let mut diagnostic =
                Diagnostic::type_mismatch(*span, name, "MapEntry".into(), entry.ty.to_string());
            diagnostic.notes = entry.notes.clone();
            diagnostic.help = Some(
                "Pass a java.util.Map.Entry, such as an entry from a map or a successful find."
                    .into(),
            );
            self.diagnostics.push(diagnostic);
        }
        entry.position_value(item, index)
    }

    fn map_entry_item_type(
        &mut self,
        ty: &Type,
        proof: Option<&LiteralContainer>,
        index: usize,
        access: &mut EntryAccess,
    ) -> Type {
        match ty {
            Type::Never => Type::Never,
            Type::MapEntry(items) => {
                // An implementation may execute arbitrary code in getKey/getValue.
                self.may_throw();
                items[index].clone()
            }
            Type::Nil => {
                access.rejected = true;
                self.null_pointer();
                Type::Never
            }
            Type::Union(parts) => Type::union(
                parts
                    .iter()
                    .map(|part| self.map_entry_item_type(part, proof, index, access)),
            ),
            Type::Parameter(parameter) if let Some(upper) = &parameter.upper => {
                self.map_entry_item_type(upper, proof, index, access)
            }
            ty if has_closed_scalar_class(ty)
                || matches!(ty, Type::Uuid | Type::JvmArray(_))
                || proof.is_some_and(|proof| proof.proves_ordinary_collection_class(ty)) =>
            {
                access.rejected = true;
                self.class_cast();
                Type::Never
            }
            _ => {
                access.unchecked = true;
                self.may_throw();
                Type::Unknown
            }
        }
    }

    pub(super) fn symbol_map_key(
        &mut self,
        form: &Form,
        env: &Env,
        reachable: bool,
    ) -> Option<Type> {
        let Kind::Symbol(name) = &form.kind else {
            return None;
        };
        if !name.contains('/') && name.find('.').is_some_and(|dot| dot > 0) {
            return None;
        }
        let known = if let Some(binding) = env.get(name) {
            &binding.known
        } else {
            match self
                .model
                .declared_value(name, self.globals, form.span.start.offset)?
            {
                DeclaredValue::Literal(literal) => &literal.ty,
                DeclaredValue::ExternLiteral(literal) => &literal.ty,
                _ => return None,
            }
        };
        if !known.is_literal_map_key() {
            return None;
        }
        // Record evidence at the written symbol through the ordinary expression path.
        let checked = self
            .inspect_path(reachable && env.reachable(), |checker| {
                checker.infer(form, env)
            })
            .known;
        checked.is_literal_map_key().then_some(checked)
    }

    pub(in crate::checker) fn literal_map_key(&self, form: &Form) -> Option<Type> {
        literal_key_type(form, |key| self.model.key(key))
    }

    pub(super) fn read_map_key(
        &mut self,
        form: &Form,
        env: &Env,
        name: &str,
        allow_index: bool,
    ) -> Option<Type> {
        let key = self.infer(form, env);
        if key.stops_evaluation() {
            return Some(Type::Never);
        }
        self.validate_map_key(key, form.span, name, allow_index)
    }

    pub(super) fn validate_map_key(
        &mut self,
        key: Value,
        span: Span,
        name: &str,
        allow_index: bool,
    ) -> Option<Type> {
        if key.known.is_lookup_key(allow_index) {
            Some(key.known)
        } else {
            self.unsupported(
                span,
                format!(
                    "{name} analysis supports nil, boolean, character, keyword, string and symbol keys{}, got {}",
                    if allow_index {
                        " and known integer keys"
                    } else {
                        ""
                    },
                    key.ty
                ),
            );
            None
        }
    }

    pub(in crate::checker) fn lookup_form(
        &mut self,
        xs: &[Form],
        span: Span,
        env: &Env,
        name: &str,
    ) -> Value {
        let required = name == "clojure.core/req!";
        if !(3..=if required { 3 } else { 4 }).contains(&xs.len()) {
            return self.reject_runtime_arity(
                &xs[1..],
                span,
                env,
                format!(
                    "Invalid arity for {name}: expected a collection and key{}",
                    if required {
                        ""
                    } else {
                        " and optional default"
                    }
                ),
            );
        }
        let args: Vec<_> = self.eval_args(&xs[1..], env, true).collect();
        if !call_returns(&args) {
            return Value::new(Type::Never);
        }
        let mut args = args.into_iter();
        let (target, _) = args.next().unwrap();
        let (key, key_span) = args.next().unwrap();
        let default = args.next().map(|(value, _)| value);
        let indexed = self.ordinary_vector_lookup(
            (&target, &key.known),
            (&xs[1], &xs[2]),
            xs[0].symbol().unwrap(),
            env,
            |_, item| item,
        );
        let scalar = scalar_without_lookup(&target.known);
        let key = if scalar
            || indexed.is_some()
            || matches!(target.known, Type::Set(_) | Type::JvmArray(_))
            || (vector_lookup_target(&target.known) && key.known.is_vector_lookup_key())
        {
            key.known
        } else {
            let Some(key) = self.validate_map_key(key, key_span, name, true) else {
                self.may_throw();
                return Value::new(Type::Unknown);
            };
            key
        };
        if !scalar && (target.known.contains_unknown() || key.contains_unknown()) {
            self.may_throw();
        }
        let equivalent_key = target.equivalent_literal_map_key_choices(&key);
        let key = equivalent_key.as_ref().unwrap_or(&key);
        let branch_presence = (!matches!(target.known, Type::JvmArray(_))
            || super::stable_array_key(key))
        .then(|| self.lookup_presence(&xs[1], &xs[2], env))
        .flatten();
        let presence = branch_presence.or_else(|| target.set_presence(key));
        let absent_binding = xs[2].symbol().filter(|_| branch_presence == Some(false));
        let result = if let Some(indexed) = indexed {
            let missing = if required {
                if indexed.may_miss && presence.is_none() {
                    self.illegal_argument();
                }
                Type::Never
            } else {
                default
                    .as_ref()
                    .map_or(Type::Nil, |value| value.known.clone())
            };
            let mut notes = target.notes.clone();
            if let Some(default) = default {
                notes.extend(default.notes);
            }
            let result = Value::with_notes(indexed.or(missing, presence), notes);
            if required {
                self.check_required_lookup_result(result, &target, key, key_span, absent_binding)
            } else {
                result
            }
        } else if required {
            let present = presence.or_else(|| {
                if matches!(target.known, Type::JvmArray(_)) {
                    self.array_lookup_presence(key, target.known_array_length())
                } else {
                    key_presence(&target.known, key)
                }
            });
            if present != Some(true) {
                self.illegal_argument();
            }
            let target = if presence == Some(false) {
                Value::new(Type::Nil)
            } else {
                target
            };
            self.checked_lookup(&target, key, Lookup::Required, key_span, absent_binding)
        } else {
            self.lookup_with_presence(&target, key, default.as_ref(), key_span, presence)
        };
        self.observe_lookup(xs[2].without_metadata().span, &result);
        result
    }

    pub(super) fn lookup_with_presence(
        &mut self,
        target: &Value,
        key: &Type,
        default: Option<&Value>,
        span: Span,
        presence: Option<bool>,
    ) -> Value {
        match presence {
            Some(true) => self.lookup_value(target, key, Lookup::Required, span),
            Some(false) => default.cloned().unwrap_or_else(|| Value::new(Type::Nil)),
            None => self.lookup_default(target, key, default, span),
        }
    }

    pub(in crate::checker) fn find_entry(
        &mut self,
        (target, span): &(Value, Span),
        key: &(Value, Span),
        written: Option<WrittenBuiltin<'_>>,
    ) -> Value {
        let presence = written.as_ref().and_then(|call| {
            let [target, key] = call.operands else {
                return None;
            };
            self.lookup_presence(target, key, call.env)
        });
        if presence == Some(false)
            && ordinary_vector(target)
            && written.is_some_and(|call| {
                let [target_form, index_form] = call.operands else {
                    return false;
                };
                call.env.vector_membership(target_form, index_form) == Some(false)
                    && self
                        .model
                        .can_use_standard_core(call.operator, self.globals)
            })
        {
            return Value::new(Type::Nil);
        }
        if let Some(indexed) = written.and_then(|call| {
            let [target_form, index_form] = call.operands else {
                return None;
            };
            self.ordinary_vector_lookup(
                (target, &key.0.known),
                (target_form, index_form),
                call.operator,
                call.env,
                |index, item| Type::MapEntry(Box::new([index.clone(), item])),
            )
        }) {
            return Value::with_notes(indexed.or(Type::Nil, presence), target.notes.clone());
        }
        let start = self.diagnostics.len();
        let equivalent_key = target.equivalent_literal_map_key_choices(&key.0.known);
        let result = match &equivalent_key {
            Some(key_type) => self.find_at(&target.known, key_type, key.1, presence),
            None => self.find_type(&target.known, key, *span, presence),
        };
        self.dedup_diagnostics(start);
        let mut result = Value::with_notes(result, target.notes.clone());
        if let Type::MapEntry(items) = &result.known
            && let Some(container) = &target.literal_container
        {
            let stored = if matches!(target.known, Type::Map(_)) {
                container.map_field(equivalent_key.as_ref().unwrap_or(&key.0.known))
            } else {
                key.0
                    .known
                    .associative_index()
                    .and_then(|index| usize::try_from(index).ok())
                    .and_then(|index| container.position_child(index))
            };
            if let Some(stored) = stored.filter(|proof| proof.matches_type(&items[1])) {
                result.literal_container = Some(LiteralContainer::Positions(Arc::from([
                    None,
                    Some(stored.clone()),
                ])));
            }
        }
        result
    }

    fn find_type(
        &mut self,
        target: &Type,
        key: &(Value, Span),
        span: Span,
        presence: Option<bool>,
    ) -> Type {
        match target {
            Type::Nil if presence == Some(true) => Type::Never,
            Type::Nil | Type::Never => target.clone(),
            Type::Any | Type::Unknown => {
                self.may_throw();
                Type::Unknown
            }
            Type::Union(parts) => Type::union(
                parts
                    .iter()
                    .map(|part| self.find_type(part, key, span, presence)),
            ),
            Type::Parameter(parameter) if let Some(upper) = &parameter.upper => {
                self.find_type(upper, key, span, presence)
            }
            ty if ty.is_vector() || matches!(ty, Type::Map(_)) => {
                let (key, key_span) = key;
                if ty.is_vector() && key.known.is_vector_lookup_key() {
                    return self.find_at(target, &key.known, *key_span, presence);
                }
                let valid = self.validate_map_key(key.clone(), *key_span, "find", true);
                valid.map_or(Type::Unknown, |key| {
                    self.find_at(target, &key, *key_span, presence)
                })
            }
            actual => {
                self.illegal_argument();
                self.diagnostics.push(Diagnostic::type_mismatch(
                    span,
                    "clojure.core/find",
                    "Map, Vector or Nil".into(),
                    actual.inferred().to_string(),
                ));
                Type::Never
            }
        }
    }

    fn find_at(&mut self, target: &Type, key: &Type, span: Span, presence: Option<bool>) -> Type {
        match key {
            Type::Unknown => {
                self.may_throw();
                return Type::Unknown;
            }
            Type::Never => return Type::Never,
            Type::Union(parts) => {
                return Type::union(
                    parts
                        .iter()
                        .map(|key| self.find_at(target, key, span, presence)),
                );
            }
            _ => {}
        }
        let entry = |stored_key: &Type, value: &Type| {
            Type::MapEntry(Box::new([stored_key.clone(), value.clone()]))
        };
        if let Type::Map(map) = target {
            // An associative input can use a comparator that rejects the key.
            self.may_throw();
            if presence == Some(false) {
                return Type::Nil;
            }
            let with_absence = |candidate: Type| {
                if presence == Some(true) && candidate != Type::Never {
                    candidate
                } else {
                    candidate.nilable()
                }
            };
            if let Some((stored, field)) = map.fields.get_key_value(key) {
                return if field.required {
                    entry(stored, &field.ty)
                } else if field.ty == Type::Never {
                    Type::Nil
                } else {
                    with_absence(entry(stored, &field.ty))
                };
            }
            let extra = match &map.extra {
                ExtraFields::Open => return self.undeclared_key(key, span),
                ExtraFields::Typed(types) => Some(Type::MapEntry(types.clone())),
                ExtraFields::Closed => None,
            };
            if key.is_literal_map_key() {
                return extra.map_or(Type::Nil, with_absence);
            }
            let stored = map
                .fields
                .iter()
                .filter(|(stored, field)| field.ty != Type::Never && key.key_overlaps(stored))
                .map(|(stored, field)| entry(stored, &field.ty));
            return with_absence(Type::union(stored.chain(extra)));
        }
        let Some(index) = key.associative_index() else {
            return match (target.vector_lookup_range(key), presence) {
                (Some(IndexedRange::Present(item)), _) => entry(key, &item),
                (Some(IndexedRange::Optional(item)), Some(true)) => entry(key, &item),
                (Some(IndexedRange::Optional(item)), None) => entry(key, &item).nilable(),
                _ => Type::Nil,
            };
        };
        match target
            .indexed_item(index)
            .expect("an indexed associative target")
        {
            IndexedItem::Present(value) if key.may_be_byte_or_short() => {
                entry(key, value).nilable()
            }
            IndexedItem::Present(value) => entry(key, value),
            IndexedItem::PresentChar(_) => unreachable!("indexed find excludes strings"),
            IndexedItem::Optional(value) => entry(key, value).nilable(),
            IndexedItem::Absent(_) => Type::Nil,
        }
    }

    pub(in crate::checker) fn narrow_contains(&self, args: &[Form], truth: bool, env: &mut Env) {
        let [target, key] = args else { return };
        let key_symbol = key
            .symbol()
            .and_then(|name| env.get(name).map(|v| (name, &v.known)));
        if let Some(collection) = target.symbol()
            && env
                .get(collection)
                .is_some_and(|value| matches!(value.known, Type::JvmArray(_)))
        {
            // Repeating a custom Number's intValue call can give a different index.
            if let Some((key_name, ty)) = key_symbol
                && super::stable_array_key(ty)
                && let Some(collection) = self.presence_collection(target, env)
                && let Some(key) = env.direct_selector(key_name)
            {
                env.set_presence(collection, key.root, truth);
            }
            return;
        }
        let exact = self.written_map_key(key).or_else(|| {
            key_symbol
                .filter(|(_, ty)| ty.is_literal_map_key())
                .map(|(_, ty)| ty.clone())
        });
        if let Some(key) = exact {
            self.narrow_subject(target, env, |ty| narrow_key_presence(ty, &key, truth));
        } else if let Some((key_name, ty)) = key_symbol
            && (ty.has_stable_integer_conversion()
                || !target
                    .symbol()
                    .and_then(|name| env.get(name))
                    .is_some_and(|value| vector_lookup_target(&value.known)))
            && let Some(collection) = self.presence_collection(target, env)
            && let Some(key) = env.direct_selector(key_name)
        {
            env.set_presence(collection, key.root, truth);
        }
    }
}
