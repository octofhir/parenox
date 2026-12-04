//! Lexical locals and presence facts scoped to the current bindings.
use std::collections::BTreeMap;
use std::sync::Arc;

use super::Value;
use super::flow::ComparisonConstraint;
use super::jvm_primitives::JvmValueClass;
use super::metadata::{JavaTypeHint, java_type_hint};
use crate::reader::{Form, Kind};
use crate::types::Type;

pub(super) const MAX_SELECTOR_KEYS: usize = 32;

#[derive(Clone, Default)]
pub(super) struct Env {
    bindings: BTreeMap<String, Binding>,
    inline_functions: BTreeMap<String, CapturedInline>,
    next_binding: usize,
    retained_owners: BTreeMap<BindingId, Value>,
    pinned_owners: Vec<BindingId>,
    java_hints: BTreeMap<String, JavaTypeHint<String>>,
    presence: Vec<Presence>,
    index_bounds: Vec<(Selector, Selector)>,
    vector_membership: Vec<((Selector, Selector), bool)>,
    selectors: BTreeMap<String, Selector>,
    result_guards: BTreeMap<String, Arc<ResultGuard>>,
    impossible: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct BindingId(usize);

#[derive(Clone)]
struct Binding {
    id: BindingId,
    value: Value,
    jvm_class: JvmValueClass,
    qualified_identifier: bool,
    // Compiler evidence from a simple immutable initializer, not flow type.
    jvm_descriptor: Option<Arc<str>>,
}

#[derive(Clone)]
pub(super) enum CapturedInline {
    Single(Arc<CapturedFn>),
    Group {
        group: Arc<LetFnGroup>,
        index: usize,
    },
}

pub(super) struct CapturedFn {
    pub form: Form,
    pub scope: Env,
}

pub(super) struct LetFnGroup {
    pub scope: Env,
    pub definitions: Box<[(String, Form)]>,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct SelectorRoot {
    name: Option<String>,
    id: BindingId,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Selector {
    pub root: SelectorRoot,
    pub keys: Vec<Type>,
}

pub(super) enum ResultGuard {
    Type {
        subject: Selector,
        ty: Type,
    },
    IndexRange {
        index: Selector,
        domain: Type,
        vector: Option<Selector>,
    },
    Presence {
        collection: Selector,
        key: GuardedKey,
        result: PresenceResult,
    },
    VectorMembership {
        vector: Selector,
        index: Selector,
        result: PresenceResult,
    },
    StringPredicate {
        receiver: Selector,
        needle: String,
        matches: fn(&str, &str) -> bool,
    },
    TypePredicate {
        subject: Selector,
        expected: Type,
        true_when_matching: bool,
    },
    Comparison {
        subject: Selector,
        constraint: ComparisonConstraint,
    },
    ShortCircuit {
        truth: bool,
        operands: Box<[Arc<ResultGuard>]>,
    },
    /// The initializer returns its first `or` operand when the gate
    /// selects that arm and the operand is truthy.
    GuardedOr {
        gate: SelectorRoot,
        on_truth: bool,
        first: SelectorRoot,
    },
}

pub(super) enum PresenceResult {
    Boolean,
    Entry,
}

pub(super) enum GuardedKey {
    Literal(Type),
    Binding(SelectorRoot),
}

impl Selector {
    pub(super) fn field(&self, key: Type) -> Option<Self> {
        if self.keys.len() >= MAX_SELECTOR_KEYS {
            return None;
        }
        let mut child = self.clone();
        child.keys.push(key);
        Some(child)
    }
}

#[derive(Clone)]
struct Presence {
    collection: Selector,
    key: SelectorRoot,
    present: bool,
}

impl Env {
    pub(super) fn new() -> Self {
        Self::default()
    }

    pub(super) fn get(&self, name: &str) -> Option<&Value> {
        self.bindings.get(name).map(|binding| &binding.value)
    }

    pub(super) fn get_mut(&mut self, name: &str) -> Option<&mut Value> {
        self.bindings
            .get_mut(name)
            .map(|binding| &mut binding.value)
    }

    pub(super) fn contains_key(&self, name: &str) -> bool {
        self.bindings.contains_key(name)
    }

    /// Capture the current resource before another binding can shadow it.
    pub(super) fn resource_scope(&self, name: &str) -> Self {
        let mut resource = Self::new();
        if let Some(binding) = self.bindings.get(name) {
            resource.bindings.insert(name.into(), binding.clone());
        }
        if let Some(hint) = self.java_hints.get(name) {
            resource.java_hints.insert(name.into(), hint.clone());
        }
        resource
    }

    pub(super) fn prove_qualified_identifier(&mut self, name: &str, wanted: Type) {
        if let Some(binding) = self.bindings.get_mut(name) {
            let known = &binding.value.known;
            let parts = match known {
                Type::Union(parts) => parts.as_slice(),
                ty => std::slice::from_ref(ty),
            };
            // Do not replace a generic witness with a concrete identifier type.
            if parts.iter().any(|ty| matches!(ty, Type::Parameter(_))) {
                return;
            }
            let narrowed = known.known_intersection(&wanted).unwrap_or(wanted);
            self.impossible |= narrowed == Type::Never;
            binding.value.narrow(narrowed);
            binding.qualified_identifier = true;
        }
    }

    pub(super) fn is_qualified_identifier(&self, name: &str) -> bool {
        self.bindings
            .get(name)
            .is_some_and(|binding| binding.qualified_identifier)
    }

    pub(super) fn inline_function(&self, name: &str) -> Option<&CapturedInline> {
        self.inline_functions.get(name)
    }

    pub(super) fn inline_functions(&self) -> impl Iterator<Item = &CapturedInline> {
        self.inline_functions.values()
    }

    pub(super) fn mark_inline(&mut self, name: &str, function: CapturedInline) {
        self.inline_functions.insert(name.into(), function);
    }

    pub(super) fn refine_capture(&self, caller: &Self) -> Self {
        let mut scope = self.clone();
        for (name, binding) in &mut scope.bindings {
            let current = caller
                .bindings
                .get(name)
                .filter(|current| current.id == binding.id)
                .map(|current| &current.value)
                .or_else(|| caller.retained_owners.get(&binding.id));
            if let Some(value) = current {
                binding.value = value.clone();
            }
        }
        for (id, value) in &mut scope.retained_owners {
            if let Some(current) = caller.retained_owners.get(id) {
                *value = current.clone();
            }
        }
        scope
    }

    pub(super) fn insert(&mut self, name: String, value: Value) {
        self.insert_selected(name, value, None);
    }

    pub(super) fn insert_selected(
        &mut self,
        name: String,
        mut value: Value,
        source: Option<Selector>,
    ) {
        self.inline_functions.remove(&name);
        self.result_guards.remove(&name);
        self.java_hints.remove(&name);
        let old_selection = match source {
            Some(source) => self.selectors.insert(name.clone(), source),
            None => self.selectors.remove(&name),
        };
        let id = self.next_binding_id();
        // Expression witnesses belong to their original syntax. Only bindings
        // that preserve a compiler class install a separate descriptor below.
        value.jvm_result = None;
        // An initializer can capture an old owner even when this binding
        // uses its name again. Only keep values with surviving selectors.
        let binding = Binding {
            id,
            value,
            jvm_class: JvmValueClass::Unknown,
            qualified_identifier: false,
            jvm_descriptor: None,
        };
        if let Some(old) = self.bindings.insert(name, binding)
            && self.owner_in_use(old.id)
        {
            self.retained_owners.insert(old.id, old.value);
        }
        if let Some(old) = old_selection {
            self.release_unused_owner(old.root.id);
        }
    }

    fn next_binding_id(&mut self) -> BindingId {
        let id = BindingId(self.next_binding);
        self.next_binding += 1;
        id
    }

    fn owner_in_use(&self, owner: BindingId) -> bool {
        self.pinned_owners.contains(&owner)
            || self
                .selectors
                .values()
                .any(|selector| selector.root.id == owner)
    }

    fn release_unused_owner(&mut self, id: BindingId) {
        if self.retained_owners.contains_key(&id) && !self.owner_in_use(id) {
            self.retained_owners.remove(&id);
        }
    }

    pub(super) fn java_hint<'a>(&'a self, form: &'a Form) -> Option<JavaTypeHint<&'a str>> {
        if let Kind::List(items) = &form.without_metadata().kind
            && let Some((head, body)) = items.split_first()
        {
            match (head.symbol(), body) {
                // The JVM compiler derives the class from the final expression.
                (Some("do"), _) => return self.java_hint(body.last()?),
                (Some("if"), [_, yes] | [_, yes, _]) => {
                    let no = body.get(2);
                    let when_true = self.java_hint(yes);
                    let when_false = no.and_then(|no| self.java_hint(no));
                    return match (when_true, when_false) {
                        (a, b) if a == b => a,
                        (a, None) if no.is_none_or(is_nil_literal) => a,
                        (None, b) if is_nil_literal(yes) => b,
                        _ => Some(JavaTypeHint::Unresolved),
                    };
                }
                _ => {}
            }
        }
        java_type_hint(form).or_else(|| {
            form.symbol()
                .and_then(|name| self.java_hints.get(name))
                .map(JavaTypeHint::as_deref)
        })
    }

    pub(super) fn set_java_hint(&mut self, name: &str, hint: JavaTypeHint<String>) {
        self.java_hints.insert(name.into(), hint);
    }

    pub(super) fn jvm_class(&self, name: &str) -> JvmValueClass {
        self.bindings
            .get(name)
            .map_or(JvmValueClass::Unknown, |binding| binding.jvm_class)
    }

    pub(super) fn set_jvm_class(&mut self, name: &str, class: JvmValueClass) {
        self.bindings.get_mut(name).unwrap().jvm_class = class;
    }

    pub(super) fn jvm_descriptor(&self, name: &str) -> Option<&Arc<str>> {
        self.bindings.get(name)?.jvm_descriptor.as_ref()
    }

    pub(super) fn set_jvm_descriptor(&mut self, name: &str, descriptor: Arc<str>) {
        self.bindings.get_mut(name).unwrap().jvm_descriptor = Some(descriptor);
    }

    pub(super) fn is_alias(&self, name: &str) -> bool {
        self.selectors.contains_key(name)
    }

    pub(super) fn result_guard(&self, name: &str) -> Option<Arc<ResultGuard>> {
        self.result_guards.get(name).cloned()
    }

    pub(super) fn set_result_guard(&mut self, name: &str, guard: Arc<ResultGuard>) {
        self.result_guards.insert(name.into(), guard);
    }

    pub(super) fn narrow_guarded_ors(&mut self, test: &str, truth: bool) {
        if self.result_guards.is_empty() || !self.reachable() {
            return;
        }
        let Some(tested) = self.bindings.get(test).map(|binding| binding.id) else {
            return;
        };
        for (name, guard) in &self.result_guards {
            let ResultGuard::GuardedOr {
                gate: gate_root,
                first: first_root,
                on_truth,
            } = guard.as_ref()
            else {
                continue;
            };
            if gate_root.id != tested && first_root.id != tested {
                continue;
            }
            let (Some(gate), Some(first)) = (self.owner(gate_root), self.owner(first_root)) else {
                continue;
            };
            let proven = |id, positive, ty: &Type| {
                if id == tested {
                    // Unknown stays Unknown on the truthy path, but the
                    // test itself still establishes the chosen branch.
                    positive == truth
                } else {
                    (if positive { ty.falsey() } else { ty.truthy() }) == Type::Never
                }
            };
            if !proven(gate_root.id, *on_truth, &gate.known)
                || !proven(first_root.id, true, &first.known)
            {
                continue;
            }
            let first = first.known.truthy();
            let Some(binding) = self.bindings.get_mut(name) else {
                continue;
            };
            let truthy = binding.value.known.truthy();
            // Keep any narrower facts already attached to this result.
            if truthy != Type::Never && first != Type::Never {
                binding.value.narrow(if first.subtype_of(&truthy) {
                    first
                } else {
                    truthy
                });
            }
        }
    }

    pub(super) fn selector_for(&self, name: &str) -> Option<Selector> {
        self.selectors
            .get(name)
            .cloned()
            .or_else(|| self.direct_selector(name))
    }

    pub(super) fn direct_selector(&self, name: &str) -> Option<Selector> {
        Some(Selector {
            root: SelectorRoot {
                name: Some(name.into()),
                id: self.bindings.get(name)?.id,
            },
            keys: Vec::new(),
        })
    }

    /// A destructuring input without a visible local still has one saved value.
    pub(super) fn captured_selector(&mut self, value: Value) -> Selector {
        let id = self.next_binding_id();
        self.retained_owners.insert(id, value);
        Selector {
            root: SelectorRoot { name: None, id },
            keys: Vec::new(),
        }
    }

    /// Keep the initializer's owner while its pattern introduces new names.
    pub(super) fn with_owner_pinned<T>(
        &mut self,
        source: Option<&Selector>,
        bind: impl FnOnce(&mut Self) -> T,
    ) -> T {
        if let Some(source) = source {
            self.pinned_owners.push(source.root.id);
            let bound = bind(self);
            self.pinned_owners.pop();
            self.release_unused_owner(source.root.id);
            bound
        } else {
            bind(self)
        }
    }

    pub(super) fn owner(&self, root: &SelectorRoot) -> Option<&Value> {
        match root.name.as_ref().and_then(|name| self.bindings.get(name)) {
            Some(binding) if binding.id == root.id => Some(&binding.value),
            _ => self.retained_owners.get(&root.id),
        }
    }

    pub(super) fn owner_mut(&mut self, root: &SelectorRoot) -> Option<&mut Value> {
        match root
            .name
            .as_ref()
            .and_then(|name| self.bindings.get_mut(name))
        {
            Some(binding) if binding.id == root.id => Some(&mut binding.value),
            _ => self.retained_owners.get_mut(&root.id),
        }
    }

    pub(super) fn refresh_selectors(
        &mut self,
        root: &SelectorRoot,
        project: impl Fn(&[Type]) -> Option<Type>,
    ) {
        for (name, selector) in &self.selectors {
            if selector.root.id == root.id
                && let Some(ty) = project(&selector.keys)
                && let Some(binding) = self.bindings.get_mut(name)
                && ty != binding.value.known
                && projection_refines(&ty, &binding.value.known)
            {
                binding.value.narrow(ty);
            }
        }
    }

    pub(super) fn reachable(&self) -> bool {
        !self.impossible
    }

    pub(super) fn mark_impossible(&mut self) {
        self.impossible = true;
    }

    pub(super) fn has_presence_facts(&self) -> bool {
        !self.presence.is_empty() || !self.vector_membership.is_empty()
    }

    pub(super) fn presence(
        &self,
        key: &Form,
        collection: impl FnOnce() -> Option<Selector>,
    ) -> Option<bool> {
        if self.presence.is_empty() {
            return None;
        }
        let key = self.direct_selector(key.symbol()?)?.root;
        let collection = collection()?;
        self.presence.iter().rev().find_map(|fact| {
            (fact.collection == collection && fact.key == key).then_some(fact.present)
        })
    }

    pub(super) fn set_presence(&mut self, collection: Selector, key: SelectorRoot, present: bool) {
        self.presence.push(Presence {
            collection,
            key,
            present,
        });
    }

    pub(super) fn set_index_bound(&mut self, vector: Selector, index: Selector) {
        let bound = (vector, index);
        if !self.index_bounds.contains(&bound) {
            self.index_bounds.push(bound);
        }
    }

    pub(super) fn has_index_check(&self, vector: &Form, index: &Form) -> bool {
        if self.index_bounds.is_empty() && self.vector_membership.is_empty() {
            return false;
        }
        self.index_pair(vector, index).is_some_and(|pair| {
            self.index_bounds.contains(&pair) || self.membership_for(&pair) == Some(true)
        })
    }

    pub(super) fn set_vector_membership(
        &mut self,
        vector: Selector,
        index: Selector,
        present: bool,
    ) {
        let pair = (vector, index);
        if self.membership_for(&pair) != Some(present) {
            self.vector_membership.push((pair, present));
        }
    }

    pub(super) fn vector_membership(&self, vector: &Form, index: &Form) -> Option<bool> {
        if self.vector_membership.is_empty() {
            return None;
        }
        self.membership_for(&self.index_pair(vector, index)?)
    }

    fn membership_for(&self, pair: &(Selector, Selector)) -> Option<bool> {
        self.vector_membership
            .iter()
            .rev()
            .find_map(|(members, present)| (members == pair).then_some(*present))
    }

    fn index_pair(&self, vector: &Form, index: &Form) -> Option<(Selector, Selector)> {
        self.stable_local(vector.symbol())
            .zip(self.stable_local(index.symbol()))
    }

    pub(super) fn stable_local(&self, name: Option<&str>) -> Option<Selector> {
        let name = name?;
        // A lexical alias shares the value. Separate lookups can call user code.
        self.selectors
            .get(name)
            .filter(|selector| selector.keys.is_empty())
            .cloned()
            .or_else(|| self.direct_selector(name))
    }
}

fn projection_refines(projected: &Type, previous: &Type) -> bool {
    if projected.subtype_of(previous) {
        return true;
    }
    // Eliminating a branch can leave an unchanged, unchecked member of the
    // union. This removes alternatives without proving any new type contract.
    let Type::Union(previous) = previous else {
        return false;
    };
    match projected {
        Type::Union(parts) => parts.iter().all(|part| previous.contains(part)),
        part => previous.contains(part),
    }
}

fn is_nil_literal(form: &Form) -> bool {
    matches!(form.without_metadata().kind, Kind::Nil)
}
