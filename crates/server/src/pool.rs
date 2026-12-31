// SPDX-FileCopyrightText: 2026 Carl Allen
// SPDX-License-Identifier: AGPL-3.0-only

//! The decode pool's size: how many decodes run at once, and how many more
//! requests wait for one of them to end.

use core::num::NonZero;
use std::io;

use tokio::{runtime, sync::Semaphore};

/// Blocking threads beyond one per worker; tokio's default for the whole pool.
///
/// They are for the blocking work that takes no worker permit: the name
/// lookups of an object store, which a decode may be waiting for.
const UNPERMITTED_THREADS: usize = 512;

/// A worker count and a queue depth the server can run with.
#[expect(
    clippy::module_name_repetitions,
    reason = "the type is the pool itself; another name for it or for its \
              module would say less."
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pool {
    /// Decodes that run at once.
    workers: NonZero<usize>,
    /// Requests admitted beyond the workers.
    queue_depth: usize,
}

impl Pool {
    /// A pool of `workers`, with `queue_depth` requests waiting for them.
    /// Each count comes with the name of what gave it, a flag or a variable.
    ///
    /// # Errors
    ///
    /// The two together are more permits than a semaphore holds; the message
    /// has both names.
    #[inline]
    pub fn new(
        (workers, workers_name): (NonZero<usize>, &str),
        (queue_depth, queue_depth_name): (usize, &str),
    ) -> Result<Self, String> {
        let pool = Self {
            workers,
            queue_depth,
        };
        if pool.admitted() > Semaphore::MAX_PERMITS {
            return Err(format!(
                "{workers_name} and {queue_depth_name} together must be at most {}",
                Semaphore::MAX_PERMITS
            ));
        }
        Ok(pool)
    }

    /// How many decodes run at once.
    #[must_use = "this only reads the number: no worker is started"]
    #[inline]
    pub const fn workers(self) -> usize {
        self.workers.get()
    }

    /// How many requests are admitted beyond the workers.
    #[must_use = "this only reads the number: no request is admitted"]
    #[inline]
    pub const fn queue_depth(self) -> usize {
        self.queue_depth
    }

    /// How many requests that read a master are admitted at once, reading or
    /// waiting; the next one answers 503.
    #[must_use = "this only adds up the number: no request is admitted"]
    #[inline]
    pub const fn admitted(self) -> usize {
        self.workers().saturating_add(self.queue_depth)
    }

    /// The most blocking threads [`Self::runtime`] lets tokio start: one for
    /// every worker, and those for the work that takes no permit.
    const fn blocking_threads(self) -> usize {
        self.workers().saturating_add(UNPERMITTED_THREADS)
    }

    /// The runtime the server runs on, with a blocking thread for every
    /// worker: a decode that holds a permit never waits for one.
    ///
    /// # Errors
    ///
    /// The operating system refuses the runtime its threads or its event
    /// queue.
    #[inline]
    pub fn runtime(self) -> io::Result<runtime::Runtime> {
        runtime::Builder::new_multi_thread()
            .enable_all()
            .max_blocking_threads(self.blocking_threads())
            .build()
    }
}

#[cfg(test)]
mod tests {
    extern crate alloc;

    use alloc::sync::Arc;
    use core::{iter, time::Duration};
    use std::sync::Barrier;

    use tokio::time::timeout;

    use super::*;

    /// A pool of `workers` and no queue.
    fn unqueued(workers: usize) -> Pool {
        NonZero::new(workers)
            .ok_or_else(|| "no workers".to_owned())
            .and_then(|some| Pool::new((some, "--workers"), (0, "--queue-depth")))
            .expect("a pool of some workers")
    }

    /// Whether `count` blocking tasks run at once on the runtime of a pool of
    /// `workers`: each waits until all of them have started.
    fn run_at_once(workers: usize, count: usize) -> bool {
        let runtime = unqueued(workers).runtime().expect("the runtime starts");
        let barrier = Arc::new(Barrier::new(count));
        let tasks: Vec<_> = iter::repeat_with(|| {
            let shared = Arc::clone(&barrier);
            runtime.spawn_blocking(move || {
                shared.wait();
            })
        })
        .take(count)
        .collect();
        let opened = runtime.block_on(async {
            timeout(Duration::from_secs(10), async {
                for task in tasks {
                    task.await.expect("a task that only waits");
                }
            })
            .await
        });
        // Dropping the runtime would wait for the tasks still at the barrier.
        runtime.shutdown_background();
        opened.is_ok()
    }

    #[test]
    fn the_runtime_has_a_thread_for_every_worker_beyond_the_unpermitted() {
        assert_eq!(
            [1, 600, Semaphore::MAX_PERMITS].map(|workers| unqueued(workers).blocking_threads()),
            [513, 1112, Semaphore::MAX_PERMITS + 512]
        );
    }

    #[test]
    fn work_without_a_permit_has_threads_of_its_own() {
        assert!(run_at_once(1, 1 + UNPERMITTED_THREADS));
    }

    #[test]
    fn the_queue_is_admitted_beyond_the_workers() {
        let pool = NonZero::new(3)
            .ok_or_else(|| "no workers".to_owned())
            .and_then(|workers| Pool::new((workers, "--workers"), (5, "--queue-depth")))
            .expect("a small pool");
        assert_eq!(
            (pool.workers(), pool.queue_depth(), pool.admitted()),
            (3, 5, 8)
        );
    }
}
