//! Published source interfaces and their read dependencies during body checks.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use super::interfaces::Exports;

#[derive(Default)]
pub(super) struct SourceExports {
    tables: BTreeMap<String, Arc<Exports>>,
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

pub(crate) enum SourceReads {
    Names(BTreeSet<String>),
    All,
}

pub(crate) enum BodyInputChanges {
    All,
    SourceExports(BTreeSet<String>),
}

impl BodyInputChanges {
    pub(crate) fn invalidates(&self, reads: &SourceReads) -> bool {
        match (self, reads) {
            (Self::All, _) => true,
            (Self::SourceExports(changed), SourceReads::All) => !changed.is_empty(),
            (Self::SourceExports(changed), SourceReads::Names(names)) => {
                !changed.is_disjoint(names)
            }
        }
    }
}

impl SourceExports {
    pub(super) fn get(&self, namespace: &str) -> Option<&Arc<Exports>> {
        if let Some(recorder) = &self.recorder
            && let SourceReads::Names(names) = &mut *recorder.lock().unwrap()
            && !names.contains(namespace)
        {
            // A missing table or missing var can become available later.
            names.insert(namespace.to_owned());
        }
        self.tables.get(namespace)
    }

    pub(super) fn insert(&mut self, namespace: String, exports: Arc<Exports>) {
        self.tables.insert(namespace, exports);
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = (&String, &Arc<Exports>)> + Clone {
        self.record_all();
        self.tables.iter()
    }

    fn record_all(&self) {
        if let Some(recorder) = &self.recorder {
            *recorder.lock().unwrap() = SourceReads::All;
        }
    }

    pub(super) fn begin_recording(&mut self) {
        debug_assert!(self.recorder.is_none());
        self.recorder = Some(Mutex::new(SourceReads::Names(BTreeSet::new())));
    }

    pub(super) fn end_recording(&mut self) -> SourceReads {
        self.recorder.take().unwrap().into_inner().unwrap()
    }

    pub(super) fn changes(&self, before: &Self) -> BTreeSet<String> {
        if self.tables == before.tables {
            return BTreeSet::new();
        }
        self.tables
            .iter()
            .filter(|(namespace, current)| before.tables.get(*namespace) != Some(*current))
            .map(|(namespace, _)| namespace)
            .chain(
                before
                    .tables
                    .keys()
                    .filter(|name| !self.tables.contains_key(*name)),
            )
            .cloned()
            .collect()
    }
}
