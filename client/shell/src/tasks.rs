//! Running the core's futures. They are not `Send` (the core uses
//! `RefCell`), so they run on the UI thread, driven by Slint's event loop.

use std::cell::RefCell;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

/// Runs `future` on the event loop.
#[cfg(not(test))]
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    if let Err(error) = slint::spawn_local(future) {
        // Only possible once the event loop has ended, when nothing is shown anyway.
        eprintln!("notes: a task could not start: {error}");
    }
}

/// In tests there is no event loop: tasks wait in a queue until the test
/// runs them with [`run_pending`].
#[cfg(test)]
pub fn spawn(future: impl Future<Output = ()> + 'static) {
    TEST_TASKS.with(|tasks| tasks.borrow_mut().push(Box::pin(future)));
}

#[cfg(test)]
type TestTask = Pin<Box<dyn Future<Output = ()>>>;

#[cfg(test)]
thread_local! {
    static TEST_TASKS: RefCell<Vec<TestTask>> = const { RefCell::new(Vec::new()) };
}

/// Polls the queued tasks until none of them makes progress.
#[cfg(test)]
pub fn run_pending() {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    loop {
        let tasks: Vec<TestTask> = TEST_TASKS.with(|t| std::mem::take(&mut *t.borrow_mut()));
        if tasks.is_empty() {
            return;
        }
        let before = tasks.len();
        let mut waiting = Vec::new();
        for mut task in tasks {
            if task.as_mut().poll(&mut cx).is_pending() {
                waiting.push(task);
            }
        }
        let spawned = TEST_TASKS.with(|t| t.borrow().len());
        let done = before - waiting.len();
        TEST_TASKS.with(|t| t.borrow_mut().extend(waiting));
        if done == 0 && spawned == 0 {
            return;
        }
    }
}

#[derive(Default)]
struct SleepState {
    done: bool,
    waker: Option<Waker>,
}

/// Waits `duration` without blocking the event loop.
pub fn sleep(duration: Duration) -> impl Future<Output = ()> {
    Sleep {
        duration,
        state: None,
    }
}

struct Sleep {
    duration: Duration,
    state: Option<Rc<RefCell<SleepState>>>,
}

impl Future for Sleep {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let duration = self.duration;
        let state = self.state.get_or_insert_with(|| {
            let state = Rc::new(RefCell::new(SleepState::default()));
            let fired = state.clone();
            slint::Timer::single_shot(duration, move || {
                let mut fired = fired.borrow_mut();
                fired.done = true;
                if let Some(waker) = fired.waker.take() {
                    waker.wake();
                }
            });
            state
        });
        let mut state = state.borrow_mut();
        if state.done {
            Poll::Ready(())
        } else {
            state.waker = Some(cx.waker().clone());
            Poll::Pending
        }
    }
}
