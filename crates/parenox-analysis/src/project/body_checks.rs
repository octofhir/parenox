//! Prepare independent unannotated body checks for large snapshots.
use std::collections::BTreeMap;
use std::time::Instant;

use super::{FileCache, SnapshotMode, Source, check_batch};
use crate::checker::{CheckedMethodBodies, Globals, UnannotatedBodies};

const MIN_FILES: usize = 24;
const MIN_BYTES: usize = 48 * 1024;
const FILES_PER_WORKER: usize = 8;

pub(super) struct CheckedBodies {
    pub(super) methods: CheckedMethodBodies,
    pub(super) rechecked: usize,
    pub(super) elapsed_us: u64,
}

pub(super) fn check_files(
    entries: &mut [(Source<'_>, FileCache)],
    built: &[bool],
    mode: SnapshotMode<'_>,
    globals: &Globals,
) -> BTreeMap<usize, CheckedBodies> {
    if entries.len() < MIN_FILES {
        return BTreeMap::new();
    }
    let needs_check = |index: usize, source: &Source<'_>, file: &FileCache| {
        built[index]
            && mode.reports(source.path)
            && file.model.is_some()
            && file.declarations.is_some()
            && file
                .unannotated_bodies
                .as_ref()
                .is_none_or(UnannotatedBodies::needs_check)
    };
    let (files, bytes) = entries
        .iter()
        .enumerate()
        .filter(|(index, (source, file))| needs_check(*index, source, file))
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
        .filter(|(index, (source, file))| needs_check(*index, source, file))
        .collect();
    jobs.sort_unstable_by_key(|(_, (source, _))| source.source.len());
    check_batch::run(jobs, workers, || {
        // Each worker records its own source reads against the shared tables.
        let mut globals = globals.clone();
        move |(index, (source, file)): (usize, &mut (Source<'_>, FileCache))| {
            let started = Instant::now();
            let declarations = file.declarations.as_ref().unwrap();
            let model = file.model.as_ref().unwrap();
            let methods = model.check_method_bodies(declarations, source.source, &globals);
            let rechecked = UnannotatedBodies::refresh_cached(
                &mut file.unannotated_bodies,
                declarations,
                &file.forms,
                model,
                &mut globals,
                source.source,
                &methods.offsets,
            );
            (
                index,
                CheckedBodies {
                    methods,
                    rechecked,
                    elapsed_us: started.elapsed().as_micros() as u64,
                },
            )
        }
    })
    .into_iter()
    .collect()
}
