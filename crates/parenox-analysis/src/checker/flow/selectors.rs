//! Narrow immutable map reads back to their lexical owner.
use super::{has_closed_scalar_class, narrow_by_type};
use crate::checker::{
    Checker, Env, LiteralContainer,
    calls::{narrow_emptiness, narrow_seq_emptiness, ordinary_vector},
    env::{GuardedKey, MAX_SELECTOR_KEYS, PresenceResult, ResultGuard, Selector},
    maps::scalar_without_lookup,
    quote::quoted_symbol,
};
use crate::reader::{Form, Kind};
use crate::types::{Field, MapSlot, Type};

impl Checker<'_> {
    /// Only pure lookups rooted in a local are stable. In particular, a lookup
    /// default, unproved key, or shadowed core call is not a selector.
    pub(in crate::checker) fn selector(&self, form: &Form, env: &Env) -> Option<Selector> {
        match &form.without_metadata().kind {
            Kind::Symbol(name) | Kind::AnonymousArgument(name) => env.selector_for(name),
            Kind::List(forms) => {
                let (head, args) = forms.split_first()?;
                if let [target] = args
                    && head.keyword().is_some()
                {
                    let key = self.literal_map_key(head)?;
                    let mut selector = self.selector(target, env)?;
                    selector.keys.push(key);
                    return (selector.keys.len() <= MAX_SELECTOR_KEYS).then_some(selector);
                }
                let [target, key] = args else { return None };
                let op = self.unshadowed_operation(head, env)?;
                if !matches!(op.as_str(), "clojure.core/get" | "clojure.core/get-in")
                    || !self
                        .model
                        .can_use_standard_core(head.symbol()?, self.globals)
                {
                    return None;
                }
                let mut selector = self.selector(target, env)?;
                if op == "clojure.core/get" {
                    selector.keys.push(self.fixed_selector_key(key, env)?);
                } else {
                    self.append_selector_path(key, env, &mut selector)?;
                }
                (selector.keys.len() <= MAX_SELECTOR_KEYS).then_some(selector)
            }
            _ => None,
        }
    }

    fn fixed_selector_key(&self, form: &Form, env: &Env) -> Option<Type> {
        self.written_map_key(form).or_else(|| {
            let ty = &env.get(form.symbol()?)?.known;
            stable_local_key(ty).then(|| ty.clone())
        })
    }

    fn append_selector_path(&self, form: &Form, env: &Env, selector: &mut Selector) -> Option<()> {
        if let Some(keys) = form.vector() {
            if keys.is_empty() {
                return None;
            }
            self.append_selector_keys(keys, env, selector)?;
        } else {
            let value = env.get(form.symbol()?)?;
            // Tuple contracts alone don't prove that a custom vector's seq
            // visits the same elements as its indexed access.
            let keys = match (&value.known, &value.literal_container) {
                (Type::Tuple(keys), Some(LiteralContainer::Vector(_)))
                | (Type::ListTuple(keys), Some(LiteralContainer::List(_)))
                | (
                    Type::Tuple(keys) | Type::ListTuple(keys),
                    Some(LiteralContainer::VectorOrList),
                ) => keys,
                _ => return None,
            };
            if keys.is_empty()
                || keys.len() > MAX_SELECTOR_KEYS - selector.keys.len()
                || !keys.iter().all(stable_local_key)
            {
                return None;
            }
            selector.keys.extend_from_slice(keys);
        }
        Some(())
    }

    fn append_selector_keys(
        &self,
        keys: &[Form],
        env: &Env,
        selector: &mut Selector,
    ) -> Option<()> {
        if keys.len() > MAX_SELECTOR_KEYS - selector.keys.len() {
            return None;
        }
        for key in keys {
            selector.keys.push(self.fixed_selector_key(key, env)?);
        }
        Some(())
    }

    pub(in crate::checker) fn presence_collection(
        &self,
        target: &Form,
        env: &Env,
    ) -> Option<Selector> {
        let selector = self.selector(target, env)?;
        if selector.keys.is_empty() || self.path_selects_map(&selector, env) {
            Some(selector)
        } else {
            env.direct_selector(target.symbol()?)
        }
    }

    fn path_selects_map(&self, selector: &Selector, env: &Env) -> bool {
        // Repeated nested lookups are stable only when the owner's map
        // describes the entire path to the dictionary.
        let projected = env
            .owner(&selector.root)
            .filter(|_| selector.keys.iter().all(stable_local_key))
            .and_then(|owner| project_path(&owner.known, &selector.keys));
        let is_map_or_nil = |ty: &Type| matches!(ty, Type::Map(_) | Type::Nil);
        projected.is_some_and(|ty| match &ty {
            Type::Union(parts) => parts.iter().all(is_map_or_nil),
            _ => is_map_or_nil(&ty),
        })
    }

    pub(super) fn presence_result_guard(&self, form: &Form, env: &Env) -> Option<ResultGuard> {
        let Kind::List(items) = &form.without_metadata().kind else {
            return None;
        };
        let [head, target, key] = items.as_slice() else {
            return None;
        };
        let result = match self.unshadowed_operation(head, env).as_deref() {
            Some("clojure.core/contains?") => PresenceResult::Boolean,
            Some("clojure.core/find") => PresenceResult::Entry,
            _ => return None,
        };
        if !self
            .model
            .can_use_standard_core(head.symbol()?, self.globals)
        {
            return None;
        }
        if target
            .symbol()
            .and_then(|name| env.get(name))
            .is_some_and(ordinary_vector)
            && key
                .symbol()
                .and_then(|name| env.get(name))
                .is_some_and(|value| value.known.is_stable_vector_key())
        {
            return Some(ResultGuard::VectorMembership {
                vector: env.stable_local(target.symbol())?,
                index: env.stable_local(key.symbol())?,
                result,
            });
        }
        let collection = self.presence_collection(target, env)?;
        if !self.path_selects_map(&collection, env) {
            return None;
        }
        let key = if let Some(exact) = self.fixed_selector_key(key, env) {
            GuardedKey::Literal(exact)
        } else {
            GuardedKey::Binding(env.direct_selector(key.symbol()?)?.root)
        };
        Some(ResultGuard::Presence {
            collection,
            key,
            result,
        })
    }

    pub(in crate::checker) fn lookup_presence(
        &self,
        target: &Form,
        key: &Form,
        env: &Env,
    ) -> Option<bool> {
        env.vector_membership(target, key)
            .or_else(|| env.presence(key, || self.presence_collection(target, env)))
    }

    pub(in crate::checker) fn lookup_path_presence(
        &self,
        target: &Form,
        prefix: &[Form],
        key: &Form,
        env: &Env,
    ) -> Option<bool> {
        if prefix.is_empty() {
            return self.lookup_presence(target, key, env);
        }
        env.presence(key, || {
            let mut selector = self.presence_collection(target, env)?;
            self.append_selector_keys(prefix, env, &mut selector)?;
            self.path_selects_map(&selector, env).then_some(selector)
        })
    }

    pub(in crate::checker) fn narrow_subject(
        &self,
        form: &Form,
        env: &mut Env,
        refine: impl Fn(&Type) -> Type,
    ) {
        let selector = self.selector(form, env);
        // Narrow an alias directly even when the owner's declared shape does
        // not describe the path. A direct owner is narrowed through its root.
        if let Some(name) = form.symbol().filter(|name| env.is_alias(name))
            && let Some(value) = env.get_mut(name)
        {
            let narrowed = refine(&value.known);
            let impossible = narrowed == Type::Never;
            value.narrow(narrowed);
            if impossible {
                env.mark_impossible();
            }
        }
        if let Some(selector) = selector {
            refine_owner(&selector, env, refine);
        }
    }

    pub(super) fn guard_literal(&self, form: &Form) -> Option<Type> {
        self.literal_map_key(form)
            .or_else(|| quoted_symbol(form).map(|symbol| Type::Sym(symbol.to_owned())))
    }

    pub(super) fn narrow_sequence_subject(&self, form: &Form, env: &mut Env, empty: bool) {
        let local = form.symbol().and_then(|name| env.get(name));
        let proof = local
            .and_then(|value| value.literal_container.as_ref())
            .or_else(|| {
                let selector = self.selector(form, env)?;
                let root = env.owner(&selector.root)?.literal_container.as_ref()?;
                selector
                    .keys
                    .iter()
                    .try_fold(root, |proof, key| proof.map_field(key))
            });
        let proved_vector = matches!(proof, Some(LiteralContainer::Vector(_)));
        self.narrow_subject(form, env, |ty| {
            if proved_vector {
                narrow_emptiness(ty, empty)
            } else {
                narrow_seq_emptiness(ty, empty)
            }
        });
    }
}

fn stable_local_key(ty: &Type) -> bool {
    // A scalar numeric value can involve different JVM key classes. Refining
    // a declared map's slot needs an exact key in its structural model.
    ty.is_literal_map_key() && !matches!(ty, Type::Integer(_))
}

pub(in crate::checker) fn refine_owner(
    selector: &Selector,
    env: &mut Env,
    refine: impl Fn(&Type) -> Type,
) {
    if let Some(owner) = env.owner(&selector.root) {
        let narrowed = narrow_path(&owner.known, &selector.keys, &refine);
        if narrowed != owner.known {
            if narrowed == Type::Never {
                env.mark_impossible();
            } else {
                env.refresh_selectors(&selector.root, |keys| project_path(&narrowed, keys));
            }
            env.owner_mut(&selector.root).unwrap().narrow(narrowed);
        }
    }
}

fn project_path(owner: &Type, keys: &[Type]) -> Option<Type> {
    let Some((key, rest)) = keys.split_first() else {
        return Some(owner.clone());
    };
    match owner {
        Type::Never => Some(Type::Never),
        ty if scalar_without_lookup(ty) => Some(Type::Nil),
        Type::Union(parts) => parts
            .iter()
            .map(|part| project_path(part, keys))
            .collect::<Option<Vec<_>>>()
            .map(Type::union),
        Type::Map(map) => match map.slot(key) {
            MapSlot::Present(ty) => project_path(ty, rest),
            MapSlot::Optional(ty) => project_path(ty, rest).map(Type::nilable),
            MapSlot::Absent => Some(Type::Nil),
            MapSlot::Undeclared => None,
        },
        _ => None,
    }
}

fn narrow_path(owner: &Type, path: &[Type], refine: &impl Fn(&Type) -> Type) -> Type {
    let Some((key, rest)) = path.split_first() else {
        return refine(owner);
    };
    match owner {
        Type::Union(parts) => Type::union(parts.iter().map(|part| narrow_path(part, path, refine))),
        ty if scalar_without_lookup(ty) => {
            if refine(&Type::Nil) == Type::Never {
                Type::Never
            } else {
                owner.clone()
            }
        }
        Type::Map(map) => {
            let (original, originally_required) = match map.slot(key) {
                MapSlot::Present(ty) => (ty, true),
                MapSlot::Optional(ty) => (ty, false),
                MapSlot::Absent if refine(&Type::Nil) == Type::Never => return Type::Never,
                MapSlot::Absent | MapSlot::Undeclared => return owner.clone(),
            };
            // With no default, absent keys and nil intermediate maps read as nil.
            let missing_can_match = !originally_required && refine(&Type::Nil) != Type::Never;
            let ty = narrow_path(original, rest, refine);
            if !missing_can_match && ty == Type::Never {
                return Type::Never;
            }
            let required = !missing_can_match;
            if &ty == original && originally_required == required {
                return owner.clone();
            }
            let mut map = map.clone();
            map.set_field(key.clone(), Field::new(ty, required));
            Type::Map(map)
        }
        _ => owner.clone(),
    }
}

pub(in crate::checker) fn narrow_literal(actual: &Type, literal: &Type, truth: bool) -> Type {
    match (actual, literal, truth) {
        (Type::Boolean, Type::Bool(value), false) => Type::Bool(!value),
        (Type::Union(parts), _, _) => Type::union(
            parts
                .iter()
                .map(|part| narrow_literal(part, literal, truth)),
        ),
        _ if (literal.exact_long_value().is_some() && matches!(actual, Type::Integral(_)))
            || (!truth && *literal == Type::Nil)
            || has_closed_scalar_class(actual) =>
        {
            narrow_by_type(actual, literal, truth)
        }
        // User implementations of equals and equiv can match a scalar
        // literal without having its JVM class.
        _ => actual.clone(),
    }
}
