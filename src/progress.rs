//! Display-only progress; archive decisions never depend on these counters.
use std::{
    collections::VecDeque,
    io::{self, IsTerminal, Write},
    path::Path,
    sync::{mpsc, Arc, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
#[derive(Default)]
struct State {
    processed: u64,
    successful: u64,
    skipped: u64,
    failed: u64,
    bytes: u64,
    operation: String,
    finished: bool,
}
#[derive(Default)]
struct Rates {
    samples: VecDeque<(Duration, u64, u64)>,
}
impl Rates {
    fn sample(&mut self, now: Duration, bytes: u64, files: u64) -> (f64, f64) {
        self.samples.push_back((now, bytes, files));
        let cutoff = now.saturating_sub(Duration::from_secs(5));
        while self.samples.len() > 2 && self.samples[1].0 <= cutoff {
            self.samples.pop_front();
        }
        let (then, old_bytes, old_files) = self.samples[0];
        let seconds = now.saturating_sub(then).as_secs_f64();
        if seconds == 0.0 {
            return (0.0, 0.0);
        }
        (
            bytes.saturating_sub(old_bytes) as f64 / seconds / 1_048_576.0,
            files.saturating_sub(old_files) as f64 / seconds * 60.0,
        )
    }
}
pub struct Progress {
    state: Arc<Mutex<State>>,
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
}
impl Progress {
    pub fn new(stage: &'static str, total: Option<usize>) -> Self {
        crate::performance::announce();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = Arc::clone(&state);
        let (stop, receive) = mpsc::channel();
        let start = Instant::now();
        let worker = thread::spawn(move || {
            let terminal = io::stderr().is_terminal();
            let mut rates = Rates::default();
            rates.sample(Duration::ZERO, 0, 0);
            let mut last_log = Instant::now();
            let mut first = true;
            loop {
                let ending = receive.recv_timeout(Duration::from_millis(200)).is_ok();
                let state = shared.lock().unwrap();
                let (speed, per_minute) =
                    rates.sample(start.elapsed(), state.bytes, state.successful);
                if terminal || first || ending || last_log.elapsed() >= Duration::from_secs(5) {
                    let progress = if let Some(total) = total {
                        let percent = if total == 0 {
                            100
                        } else {
                            (state.processed.saturating_mul(100) / total as u64).min(100)
                        };
                        let filled = percent as usize / 5;
                        format!(
                            "[{}{}] {percent:3}% {}/{} files",
                            "=".repeat(filled),
                            "-".repeat(20 - filled),
                            state.processed,
                            total
                        )
                    } else {
                        format!("{} files found", state.processed)
                    };
                    let status = if ending {
                        if state.finished {
                            "Finished"
                        } else {
                            "Interrupted"
                        }
                    } else {
                        &state.operation
                    };
                    let line = format!("{stage} {progress} | {speed:.1} MiB/s I/O | {per_minute:.1} files/min | {} skipped, {} failed | {status}",
                        state.skipped, state.failed);
                    let mut stderr = io::stderr().lock();
                    if terminal {
                        let _ = write!(stderr, "\r\x1b[2K{line}");
                        if ending {
                            let _ = writeln!(stderr);
                        }
                    } else {
                        let _ = writeln!(stderr, "{line}");
                    }
                    let _ = stderr.flush();
                    last_log = Instant::now();
                    first = false;
                }
                if ending {
                    break;
                }
            }
        });
        Self {
            state,
            stop,
            worker: Some(worker),
        }
    }
    pub fn message(&self, message: &str) {
        let _state = self.state.lock().unwrap();
        let mut stderr = io::stderr().lock();
        if io::stderr().is_terminal() {
            let _ = write!(stderr, "\r\x1b[2K");
        }
        let _ = writeln!(stderr, "{message}");
    }
    pub fn operation(&self, operation: &str, path: &Path) {
        let name: String = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .chars()
            .filter(|c| !c.is_control())
            .take(60)
            .collect();
        self.state.lock().unwrap().operation = format!("{operation} {name}");
    }
    pub fn bytes(&self, bytes: usize) {
        self.state.lock().unwrap().bytes += bytes as u64;
    }
    pub fn file(&self, success: bool) {
        let mut state = self.state.lock().unwrap();
        state.processed += 1;
        if success {
            state.successful += 1;
        } else {
            state.failed += 1;
        }
    }
    pub fn skip(&self) {
        let mut state = self.state.lock().unwrap();
        state.processed += 1;
        state.skipped += 1;
    }
    pub fn finish(self) {
        self.state.lock().unwrap().finished = true;
        // Drop joins the renderer before reports or deletion prompts are printed.
    }
}
impl Drop for Progress {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rates_are_windowed_and_decay_when_idle() {
        let mut rates = Rates::default();
        rates.sample(Duration::ZERO, 0, 0);
        assert_eq!(
            rates.sample(Duration::from_secs(1), 2 * 1_048_576, 2),
            (2.0, 120.0)
        );
        for second in 2..=7 {
            rates.sample(Duration::from_secs(second), 2 * 1_048_576, 2);
        }
        assert_eq!(
            rates.sample(Duration::from_secs(8), 2 * 1_048_576, 2),
            (0.0, 0.0)
        );
    }
}
