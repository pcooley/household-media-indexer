//! Bounded copy work with ordered coordinator commits and exclusive in-flight destination keys.
//! The coordinator owns all database access. Workers receive owned tasks only.
use anyhow::{Context, Result};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{mpsc, Mutex},
    time::Duration,
};

pub fn run<T, R, I, K, P, W, C>(
    input: I,
    workers: usize,
    key: K,
    mut prepare: P,
    work: W,
    mut commit: C,
) -> Result<()>
where
    T: Send,
    R: Send,
    I: IntoIterator<Item = Result<T>>,
    K: Fn(&T) -> String,
    P: FnMut(&T) -> Result<()>,
    W: Fn(&T) -> Result<R> + Sync,
    C: FnMut(T, Result<R>) -> Result<()>,
{
    anyhow::ensure!(
        (1..=4).contains(&workers),
        "copy worker bound must be 1..=4"
    );
    let bound = workers * 2;
    let (send, receive) = mpsc::sync_channel::<(usize, T)>(bound);
    let receive = Mutex::new(receive);
    let (completed, results) = mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let receive = &receive;
            let completed = completed.clone();
            let work = &work;
            scope.spawn(move || loop {
                let queued = { receive.lock().unwrap().recv() };
                let Ok((id, task)) = queued else {
                    break;
                };
                let outcome =
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&task)))
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("copy worker panicked")));
                if completed.send((id, task, outcome)).is_err() {
                    break;
                }
            });
        }
        drop(completed);
        let result = (|| -> Result<()> {
            let mut input = input.into_iter();
            let mut deferred = None;
            let mut exhausted = false;
            let mut inflight = HashSet::new();
            let mut ready = BTreeMap::new();
            let (mut submitted, mut next) = (0, 0);
            loop {
                crate::run::check()?;
                while submitted - next < bound && !exhausted {
                    let task = match deferred.take().or_else(|| input.next()) {
                        Some(task) => task?,
                        None => {
                            exhausted = true;
                            break;
                        }
                    };
                    let destination = key(&task);
                    if inflight.contains(&destination) {
                        deferred = Some(Ok(task));
                        break;
                    }
                    inflight.insert(destination);
                    match prepare(&task) {
                        Ok(()) => send
                            .send((submitted, task))
                            .map_err(|_| anyhow::anyhow!("copy queue disconnected"))?,
                        Err(err) => {
                            ready.insert(submitted, (task, Err(err)));
                        }
                    }
                    submitted += 1;
                }
                if submitted == next && exhausted {
                    break;
                }
                while !ready.contains_key(&next) {
                    crate::run::check()?;
                    match results.recv_timeout(Duration::from_millis(200)) {
                        Ok((id, task, outcome)) => {
                            ready.insert(id, (task, outcome));
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(err) => return Err(err).context("copy workers disconnected"),
                    }
                }
                let (task, outcome) = ready.remove(&next).unwrap();
                let destination = key(&task);
                commit(task, outcome)?;
                inflight.remove(&destination);
                next += 1;
            }
            Ok(())
        })();
        // Even on coordinator failure, close the queue before scoped workers join.
        // Already-published verified copies remain recoverable by normal resume.
        drop(send);
        result
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    #[test]
    fn bounded_work_commits_in_order_and_serializes_duplicate_keys() {
        let active = Mutex::new(HashSet::new());
        let outstanding = AtomicUsize::new(0);
        let mut seen = Vec::new();
        run(
            (0..20).map(Ok),
            2,
            |n| (n / 2).to_string(),
            |_| Ok(()),
            |n| {
                assert!(outstanding.fetch_add(1, Ordering::SeqCst) < 2);
                assert!(active.lock().unwrap().insert(n / 2));
                if n % 3 == 0 {
                    std::thread::sleep(Duration::from_millis(2));
                }
                active.lock().unwrap().remove(&(n / 2));
                outstanding.fetch_sub(1, Ordering::SeqCst);
                Ok(*n)
            },
            |n, result| {
                assert_eq!(n, result?);
                seen.push(n);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(seen, (0..20).collect::<Vec<_>>());
        assert_eq!(outstanding.load(Ordering::SeqCst), 0);
    }
    #[test]
    fn independent_work_really_overlaps() {
        let started = AtomicUsize::new(0);
        run(
            (0..2).map(Ok),
            2,
            |n| n.to_string(),
            |_| Ok(()),
            |_| {
                started.fetch_add(1, Ordering::SeqCst);
                let deadline = std::time::Instant::now() + Duration::from_secs(2);
                while started.load(Ordering::SeqCst) != 2 {
                    anyhow::ensure!(
                        std::time::Instant::now() < deadline,
                        "workers did not overlap"
                    );
                    std::thread::yield_now();
                }
                Ok(())
            },
            |_, result| result,
        )
        .unwrap();
    }
    #[test]
    fn preparation_failure_is_recorded_without_running_work() {
        let mut seen = Vec::new();
        run(
            (0..4).map(Ok),
            2,
            |n| n.to_string(),
            |n| {
                anyhow::ensure!(*n != 1, "preparation failed");
                Ok(())
            },
            |n| {
                assert_ne!(*n, 1);
                Ok(())
            },
            |n, outcome| {
                assert_eq!(outcome.is_err(), n == 1);
                seen.push(n);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(seen, vec![0, 1, 2, 3]);
    }
    #[test]
    fn coordinator_error_joins_bounded_workers() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let result = run(
            (0..100).map(Ok),
            2,
            |n| n.to_string(),
            |_| Ok(()),
            move |_| {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            |_, _| anyhow::bail!("checkpoint failed"),
        );
        assert!(result.is_err());
        assert!(calls.load(Ordering::SeqCst) <= 4);
    }
}
