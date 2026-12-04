//! Published source interfaces and their read dependencies during body checks.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use super::interfaces::Exports;

#[derive(Default)]
pub(super) struct SourceExports {
    tables: Arc<BTreeMap<String, Arc<Exports>>>,
    recorder: Option<Mutex<SourceReads>>,
}

impl Clone for SourceExports {
    fn clone(&self) -> Self {
        self.record_all();
        Self {
            tables: self.tables.clone(),
            recorder: None,
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct SourceReads(Option<BTreeMap<String, NamespaceReads>>);

#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum NamespaceReads {
    All,
    Vars(BTreeSet<String>),
}

impl Default for SourceReads {
    fn default() -> Self {
        Self(Some(BTreeMap::new()))
    }
}

impl SourceReads {
    pub(super) fn merge(&mut self, other: &Self) {
        let (Some(current), Some(other)) = (&mut self.0, &other.0) else {
            self.0 = None;
            return;
        };
        for (namespace, reads) in other {
            match (current.get_mut(namespace), reads) {
                (None, _) => {
                    current.insert(namespace.clone(), reads.clone());
                }
                (Some(current), NamespaceReads::All) => *current = NamespaceReads::All,
                (Some(NamespaceReads::Vars(current)), NamespaceReads::Vars(names)) => {
                    for name in names {
                        if !current.contains(name) {
                            current.insert(name.clone());
                        }
                    }
                }
                (Some(NamespaceReads::All), NamespaceReads::Vars(_)) => {}
            }
        }
    }
}

pub(crate) struct BodyInputChanges(Option<BTreeMap<String, NamespaceChange>>);

enum NamespaceChange {
    AddedOrRemoved,
    Updated {
        before: Arc<Exports>,
        after: Arc<Exports>,
    },
}

impl BodyInputChanges {
    pub(crate) fn all() -> Self {
        Self(None)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.as_ref().is_some_and(BTreeMap::is_empty)
    }

    pub(crate) fn invalidates(&self, reads: &SourceReads) -> bool {
        let Some(changes) = &self.0 else {
            return true;
        };
        let Some(namespaces) = &reads.0 else {
            return !changes.is_empty();
        };
        changes.iter().any(|(namespace, change)| {
            let Some(read) = namespaces.get(namespace) else {
                return false;
            };
            match (change, read) {
                (NamespaceChange::Updated { before, after }, NamespaceReads::Vars(names)) => {
                    names.iter().any(|name| !after.same_var(before, name))
                }
                _ => true,
            }
        })
    }
}

impl SourceExports {
    pub(super) fn get(&self, namespace: &str) -> Option<&Arc<Exports>> {
        if let Some(recorder) = &self.recorder
            && let Some(namespaces) = &mut recorder.lock().unwrap().0
        {
            match namespaces.get_mut(namespace) {
                Some(read) => *read = NamespaceReads::All,
                None => {
                    namespaces.insert(namespace.to_owned(), NamespaceReads::All);
                }
            }
        }
        self.tables.get(namespace)
    }

    /// Records a single Var dependency. Callers must consult only that Var
    /// in the returned table. Missing definitions are dependencies as well.
    pub(super) fn get_var(&self, namespace: &str, qualified: &str) -> Option<&Arc<Exports>> {
        if let Some(recorder) = &self.recorder
            && let Some(namespaces) = &mut recorder.lock().unwrap().0
        {
            match namespaces.get_mut(namespace) {
                Some(NamespaceReads::Vars(names)) if !names.contains(qualified) => {
                    names.insert(qualified.to_owned());
                }
                None => {
                    namespaces.insert(
                        namespace.to_owned(),
                        NamespaceReads::Vars(BTreeSet::from([qualified.to_owned()])),
                    );
                }
                _ => {}
            }
        }
        self.tables.get(namespace)
    }

    pub(super) fn insert(&mut self, namespace: String, exports: Arc<Exports>) {
        Arc::make_mut(&mut self.tables).insert(namespace, exports);
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&String, &Arc<Exports>)> + Clone {
        self.record_all();
        self.tables.iter()
    }

    fn record_all(&self) {
        if let Some(recorder) = &self.recorder {
            recorder.lock().unwrap().0 = None;
        }
    }

    pub(super) fn begin_recording(&mut self) {
        debug_assert!(self.recorder.is_none());
        self.recorder = Some(Mutex::default());
    }

    pub(super) fn end_recording(&mut self) -> SourceReads {
        self.recorder.take().unwrap().into_inner().unwrap()
    }

    pub(super) fn changes(&self, before: &Self) -> BodyInputChanges {
        if self.tables == before.tables {
            return BodyInputChanges(Some(BTreeMap::new()));
        }
        let mut changes = BTreeMap::new();
        for (namespace, after) in self.tables.iter() {
            let change = match before.tables.get(namespace) {
                Some(old) if old == after => continue,
                Some(old) => NamespaceChange::Updated {
                    before: old.clone(),
                    after: after.clone(),
                },
                None => NamespaceChange::AddedOrRemoved,
            };
            changes.insert(namespace.clone(), change);
        }
        for namespace in before.tables.keys() {
            if !self.tables.contains_key(namespace) {
                changes.insert(namespace.clone(), NamespaceChange::AddedOrRemoved);
            }
        }
        BodyInputChanges(Some(changes))
    }
}
