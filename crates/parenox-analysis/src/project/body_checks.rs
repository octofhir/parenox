//! Prepare independent source body checks for large snapshots.
use std::collections::BTreeMap;
use std::time::Instant;

use super::{FileCache, SnapshotMode, Source, check_batch};
use crate::checker::{CheckedMethodBodies, Globals, UnannotatedBodies};

const MIN_FILES: usize = 24;
const MIN_BYTES: usize = 48 * 1024;
const FILES_PER_WORKER: usize = 8;

pub(super) struct CheckedBodies {
    pub(super) unannotated: Option<(CheckedMethodBodies, usize)>,
    pub(super) elapsed_us: u64,
}

struct Pending {
    unannotated: bool,
    tests: bool,
}

pub(super) fn check_files(
    entries: &mut [(Source<'_>, FileCache)],
    built: &[bool],
    mode: SnapshotMode<'_>,
    globals: &Globals,
    check_unannotated: bool,
    standard_assertions: bool,
) -> BTreeMap<usize, CheckedBodies> {
    if entries.len() < MIN_FILES {
        return BTreeMap::new();
    }
    let pending = |index: usize, source: &Source<'_>, file: &FileCache| {
        if !built[index] || !mode.reports(source.path) || file.model.is_none() {
            return None;
        }
        let declarations = file.declarations.as_ref()?;
        let unannotated = check_unannotated
            && file
                .unannotated_bodies
                .as_ref()
                .is_none_or(UnannotatedBodies::needs_check);
        let tests = standard_assertions
            && file.test_bodies.is_none()
            && declarations.has_test_declarations();
        (unannotated || tests).then_some(Pending { unannotated, tests })
    };
    let (files, bytes) = entries
        .iter()
        .enumerate()
        .filter(|(index, (source, file))| pending(*index, source, file).is_some())
        .fold((0, 0), |(files, bytes), (_, (source, _))| {
            (files + 1, bytes + source.source.len())
        });
    if files < MIN_FILES || bytes < MIN_BYTES {
        return BTreeMap::new();
    }
    let workers = check_batch::worker_count(files.div_ceil(FILES_PER_WORKER));
    if workers <= 1 {
        return BTreeMap::new();
    }
    let mut jobs: Vec<_> = entries
        .iter_mut()
        .enumerate()
        .filter_map(|(index, (source, file))| {
            let pending = pending(index, source, file)?;
            Some((index, source.source, pending, file))
        })
        .collect();
    jobs.sort_unstable_by_key(|(_, source, _, _)| source.len());
    check_batch::run(jobs, workers, || {
        // Each worker records its own source reads against the shared tables.
        let mut globals = globals.clone();
        move |(index, source, pending, file): (usize, &str, Pending, &mut FileCache)| {
            let started = Instant::now();
            if pending.tests {
                file.prepare_test_bodies(&mut globals);
            }
            let unannotated = pending.unannotated.then(|| {
                let declarations = file.declarations.as_ref().unwrap();
                let model = file.model.as_ref().unwrap();
                let methods = model.check_method_bodies(declarations, source, &globals);
                let rechecked = UnannotatedBodies::refresh_cached(
                    &mut file.unannotated_bodies,
                    declarations,
                    &file.forms,
                    model,
                    &mut globals,
                    &file.source,
                    &methods.offsets,
                );
                (methods, rechecked)
            });
            (
                index,
                CheckedBodies {
                    unannotated,
                    elapsed_us: started.elapsed().as_micros() as u64,
                },
            )
        }
    })
    .into_iter()
    .collect()
}
