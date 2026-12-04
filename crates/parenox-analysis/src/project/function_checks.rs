//! Check independent function roots against one published project model.
use super::{CheckedFunction, check_batch};
use crate::checker::{Function, Globals, Model};
use crate::reader::Span;

const MIN_PARALLEL_FUNCTIONS: usize = 128;
const MIN_PARALLEL_BYTES: usize = 32 * 1024;
const FUNCTIONS_PER_WORKER: usize = 64;

pub(super) struct PendingFunction<'a> {
    pub(super) function: &'a Function,
    pub(super) ranges: Vec<Span>,
}

impl PendingFunction<'_> {
    fn source_bytes(&self) -> usize {
        self.ranges
            .iter()
            .map(|span| span.end.offset - span.start.offset)
            .sum()
    }
}

pub(super) fn check_pending(
    mut pending: Vec<PendingFunction<'_>>,
    model: &Model,
    globals: &Globals,
    source: &str,
    has_declaration_findings: bool,
) -> Vec<(String, CheckedFunction)> {
    let check = |job: PendingFunction<'_>| {
        let result = model.check_function(job.function, source, globals, has_declaration_findings);
        (
            job.function.name.clone(),
            CheckedFunction {
                ranges: job.ranges,
                result,
            },
        )
    };
    let workers = if pending.len() >= MIN_PARALLEL_FUNCTIONS
        && pending
            .iter()
            .map(PendingFunction::source_bytes)
            .sum::<usize>()
            >= MIN_PARALLEL_BYTES
    {
        check_batch::worker_count(pending.len().div_ceil(FUNCTIONS_PER_WORKER))
    } else {
        1
    };
    if workers > 1 {
        pending.sort_unstable_by_key(PendingFunction::source_bytes);
    }
    check_batch::run(pending, workers, || &check)
}
