//! Coroutine scheduling with an `os.clock()` budget.
//!
//! A Rust handler can keep the straight-line control flow of a Luau coroutine
//! by calling [`yield_now`] inside a spawned [`Coroutine`]. The driver resumes
//! suspended coroutines until a [`ClockBudget`] expires. Dropping a coroutine
//! stops it at its next yield, the same way the shell discards a Luau
//! coroutine it never resumes again; the drop does not wait for that yield.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::ClockBudget;

/// Payload used to stop a body whose driver is gone.
struct Stopped;

enum Signal {
    Yield(Box<dyn Any + Send>),
    Done,
}

enum SignalPoll {
    Yield,
    Done,
    Disconnected,
    Timeout,
}

struct Current {
    yielded: Sender<Signal>,
    resumed: Receiver<()>,
}

thread_local! {
    static CURRENT: RefCell<Option<Current>> = const { RefCell::new(None) };
}

/// Yields the running coroutine until its driver resumes it.
pub fn yield_now() {
    yield_value(());
}

/// Yields a value to the driver and waits to be resumed.
///
/// Calling this outside a coroutine yields the current thread instead.
pub fn yield_value<T: Send + 'static>(value: T) {
    CURRENT.with(|cell| {
        let binding = cell.borrow();
        let Some(current) = binding.as_ref() else {
            thread::yield_now();
            return;
        };
        let _ = current.yielded.send(Signal::Yield(Box::new(value)));
        if current.resumed.recv().is_err() {
            panic::resume_unwind(Box::new(Stopped));
        }
    });
}

/// State reported by [`Coroutine::poll`].
pub enum Poll {
    /// The body is still running.
    Running,
    /// The body yielded a boxed value.
    Suspended(Box<dyn Any + Send>),
    /// The body finished.
    Ready,
}

/// A resumable Luau-style coroutine running on its own thread.
pub struct Coroutine<T> {
    signals: Receiver<Signal>,
    resume: Option<Sender<()>>,
    handle: Option<JoinHandle<Option<T>>>,
}

impl<T: Send + 'static> Coroutine<T> {
    /// Starts `body` as a suspended coroutine driver.
    #[must_use]
    #[expect(
        clippy::excessive_nesting,
        reason = "thread-local coroutine setup"
    )]
    pub fn spawn<F>(body: F) -> Self
    where
        F: FnOnce() -> T + Send + 'static,
    {
        let (yielded, signals) = mpsc::channel();
        let (resume, resumed) = mpsc::channel();
        let handle = thread::spawn(move || {
            CURRENT.with(|cell| {
                *cell.borrow_mut() = Some(Current { yielded, resumed });
            });
            let value = outcome(panic::catch_unwind(AssertUnwindSafe(body)));
            CURRENT.with(|cell| {
                if let Some(current) = cell.borrow_mut().take() {
                    let _ = current.yielded.send(Signal::Done);
                }
            });
            value
        });
        Self {
            signals,
            resume: Some(resume),
            handle: Some(handle),
        }
    }

    /// Checks whether the coroutine yielded, finished, or is still running.
    #[must_use]
    pub fn poll(&self) -> Poll {
        match self.signals.try_recv() {
            Ok(Signal::Yield(value)) => Poll::Suspended(value),
            Ok(Signal::Done) | Err(mpsc::TryRecvError::Disconnected) => {
                Poll::Ready
            }
            Err(mpsc::TryRecvError::Empty) => Poll::Running,
        }
    }

    /// Waits up to `timeout` for the next signal from the body.
    fn wait_poll(&self, timeout: Duration) -> SignalPoll {
        match self.signals.recv_timeout(timeout) {
            Ok(Signal::Yield(_)) => SignalPoll::Yield,
            Ok(Signal::Done) => SignalPoll::Done,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                SignalPoll::Disconnected
            }
            Err(mpsc::RecvTimeoutError::Timeout) => SignalPoll::Timeout,
        }
    }

    /// Resumes a suspended coroutine.
    pub fn resume(&self) {
        if let Some(resume) = self.resume.as_ref() {
            let _ = resume.send(());
        }
    }

    /// Waits for the finished body's return value.
    #[must_use]
    pub fn join(mut self) -> Option<T> {
        let handle = self.handle.take()?;
        handle.join().ok().flatten()
    }
}

impl<T> Drop for Coroutine<T> {
    fn drop(&mut self) {
        drop(self.resume.take());
    }
}

/// Maps a finished body to its value, keeping a stop and a bug apart.
fn outcome<T>(result: Result<T, Box<dyn Any + Send>>) -> Option<T> {
    match result {
        Ok(value) => Some(value),
        Err(payload) if payload.is::<Stopped>() => None,
        Err(payload) => panic::resume_unwind(payload),
    }
}

/// Drives a coroutine until it finishes or its clock budget expires.
#[must_use]
#[expect(
    clippy::excessive_nesting,
    reason = "coroutine driver handles poll and signal states"
)]
pub fn run_budgeted<T: Send + 'static>(
    coroutine: Coroutine<T>,
    seconds: f64,
) -> Option<T> {
    let budget = ClockBudget::new(seconds);
    loop {
        match coroutine.poll() {
            Poll::Suspended(_) if !budget.expired() => coroutine.resume(),
            Poll::Suspended(_) => return None,
            Poll::Ready => return coroutine.join(),
            Poll::Running if budget.expired() => return None,
            Poll::Running => {
                if budget.expired() {
                    return None;
                }
                let timeout = Duration::try_from_secs_f64(budget.remaining())
                    .unwrap_or(Duration::MAX);
                match coroutine.wait_poll(timeout) {
                    SignalPoll::Yield if !budget.expired() => {
                        coroutine.resume();
                    }
                    SignalPoll::Yield | SignalPoll::Timeout => return None,
                    SignalPoll::Done | SignalPoll::Disconnected => {
                        return coroutine.join();
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    #[expect(clippy::excessive_nesting, reason = "coroutine driver test")]
    fn coroutine_yields_and_resumes_in_order() {
        let steps = Arc::new(AtomicUsize::new(0));
        let worker = {
            let counter = Arc::clone(&steps);
            Coroutine::spawn(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                yield_now();
                counter.fetch_add(1, Ordering::SeqCst);
                yield_now();
                counter.fetch_add(1, Ordering::SeqCst);
                7
            })
        };
        assert_eq!(run_budgeted(worker, 1.0), Some(7));
        assert_eq!(steps.load(Ordering::SeqCst), 3);
    }

    #[test]
    #[expect(clippy::excessive_nesting, reason = "coroutine driver test")]
    fn yielded_values_reach_the_driver() {
        let coroutine = Coroutine::spawn(|| {
            yield_value(41_u32);
            0
        });
        let mut saw_value = false;
        let budget = ClockBudget::new(1.0);
        let mut value = None;
        while !budget.expired() {
            match coroutine.poll() {
                Poll::Suspended(payload) => {
                    value = payload.downcast::<u32>().ok().map(|value| *value);
                    saw_value = true;
                    coroutine.resume();
                    break;
                }
                Poll::Ready => break,
                Poll::Running => thread::yield_now(),
            }
        }
        assert!(saw_value);
        assert_eq!(value, Some(41));
        assert_eq!(coroutine.join(), Some(0));
    }

    fn boom() -> u32 {
        panic!("boom")
    }

    #[test]
    fn a_stopped_body_and_a_panicking_body_stay_distinct() {
        let stopped = panic::catch_unwind(|| {
            panic::resume_unwind(Box::new(Stopped));
        });
        assert_eq!(outcome::<u32>(stopped), None);

        let caught =
            panic::catch_unwind(|| outcome::<u32>(panic::catch_unwind(boom)));
        let payload = caught.expect_err("a real panic is re-raised");
        assert_eq!(
            payload.downcast_ref::<&str>().copied(),
            Some("boom"),
            "the original message survives"
        );
    }

    #[test]
    fn dropping_does_not_wait_for_the_body() {
        use std::time::{Duration, Instant};

        let coroutine = Coroutine::spawn(|| {
            thread::sleep(Duration::from_millis(300));
            yield_now();
            1_u32
        });
        let start = Instant::now();
        drop(coroutine);
        assert!(
            start.elapsed() < Duration::from_millis(150),
            "drop waited for the body"
        );
    }

    #[test]
    fn expired_budget_stops_the_driver() {
        let coroutine = Coroutine::spawn(|| {
            yield_now();
            1
        });
        assert_eq!(run_budgeted(coroutine, 0.0), None);
    }

    #[test]
    fn a_body_that_sleeps_before_yielding_completes_within_budget() {
        let coroutine = Coroutine::spawn(|| {
            thread::sleep(Duration::from_millis(20));
            yield_now();
            1_u32
        });
        assert_eq!(run_budgeted(coroutine, 1.0), Some(1));
    }
    #[test]
    fn infinite_budget_still_resumes() {
        let coroutine = Coroutine::spawn(|| {
            yield_now();
            1_u32
        });
        assert_eq!(run_budgeted(coroutine, f64::INFINITY), Some(1));
    }
}
