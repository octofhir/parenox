//! Check independent function roots against one published project model.
use std::sync::Mutex;
use std::thread;

use super::CheckedFunction;
use crate::checker::{Function, Globals, Model};
use crate::reader::Span;

const MIN_PARALLEL_FUNCTIONS: usize = 128;
const MIN_PARALLEL_BYTES: usize = 32 * 1024;
const FUNCTIONS_PER_WORKER: usize = 64;
const MAX_WORKERS: usize = 8;
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;
const QUEUE_BATCH: usize = 8;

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
        thread::available_parallelism()
            .map_or(1, usize::from)
            .min(MAX_WORKERS)
            .min(pending.len().div_ceil(FUNCTIONS_PER_WORKER))
    } else {
        1
    };
    if workers == 1 {
        return pending.into_iter().map(check).collect();
    }

    pending.sort_unstable_by_key(PendingFunction::source_bytes);
    let work = Mutex::new(pending);
    let run = || {
        let mut checked = Vec::new();
        loop {
            let batch: [_; QUEUE_BATCH] = {
                let mut work = work.lock().unwrap();
                std::array::from_fn(|_| work.pop())
            };
            if batch[0].is_none() {
                break;
            }
            checked.extend(batch.into_iter().flatten().map(check));
        }
        checked
    };
    thread::scope(|scope| {
        let mut threads = Vec::with_capacity(workers - 1);
        for _ in 1..workers {
            let Ok(worker) = thread::Builder::new()
                .stack_size(WORKER_STACK_BYTES)
                .spawn_scoped(scope, run)
            else {
                break;
            };
            threads.push(worker);
        }
        // The caller processes jobs even if no worker could start.
        let mut checked = run();
        for worker in threads {
            checked.extend(worker.join().expect("function check worker failed"));
        }
        checked
    })
}
