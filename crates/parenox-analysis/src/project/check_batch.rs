//! Shared worker scheduling for checks against a published project snapshot.
use std::sync::Mutex;
use std::thread;

const MAX_WORKERS: usize = 8;
const WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;
const QUEUE_BATCH: usize = 8;

pub(super) fn worker_count(limit: usize) -> usize {
    thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_WORKERS)
        .min(limit)
}

pub(super) fn run<Job: Send, Checked: Send>(
    jobs: Vec<Job>,
    workers: usize,
    check: impl Fn(Job) -> Checked + Sync,
) -> Vec<Checked> {
    if workers <= 1 {
        return jobs.into_iter().map(check).collect();
    }
    let batch_size = jobs.len().div_ceil(workers * QUEUE_BATCH).min(QUEUE_BATCH);
    let work = Mutex::new(jobs);
    let run = || {
        let mut checked = Vec::new();
        loop {
            let batch = {
                let mut work = work.lock().unwrap();
                let mut batch = [const { None }; QUEUE_BATCH];
                for job in &mut batch[..batch_size] {
                    *job = work.pop();
                }
                batch
            };
            if batch[0].is_none() {
                break;
            }
            checked.extend(batch.into_iter().flatten().map(&check));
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
            checked.extend(worker.join().expect("project check worker failed"));
        }
        checked
    })
}
