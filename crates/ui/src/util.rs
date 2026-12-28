use crate::Task;
use std::{
    future::Future,
    ops::AddAssign,
    panic::Location,
    pin::Pin,
    sync::atomic::{AtomicUsize, Ordering::SeqCst},
    task,
};

#[pin_project::pin_project]
pub struct WithTimeout<T> {
    #[pin]
    future: T,
    #[pin]
    timer: Task<()>,
}

#[derive(Debug, thiserror::Error)]
#[error("Timed out before future resolved")]
/// Error returned by with_timeout when the timeout duration elapsed before the future resolved
pub struct Timeout;

impl<T: Future> Future for WithTimeout<T> {
    type Output = Result<T::Output, Timeout>;

    fn poll(self: Pin<&mut Self>, cx: &mut task::Context) -> task::Poll<Self::Output> {
        let this = self.project();

        if let task::Poll::Ready(output) = this.future.poll(cx) {
            task::Poll::Ready(Ok(output))
        } else if this.timer.poll(cx).is_ready() {
            task::Poll::Ready(Err(Timeout))
        } else {
            task::Poll::Pending
        }
    }
}

/// Increment the given atomic counter if it is not zero.
/// Return the new value of the counter.
pub(crate) fn atomic_incr_if_not_zero(counter: &AtomicUsize) -> usize {
    let mut loaded = counter.load(SeqCst);
    loop {
        if loaded == 0 {
            return 0;
        }
        match counter.compare_exchange_weak(loaded, loaded + 1, SeqCst, SeqCst) {
            Ok(x) => return x + 1,
            Err(actual) => loaded = actual,
        }
    }
}

/// Returns the value and adds one to it.
pub(crate) fn post_inc<T: From<u8> + AddAssign<T> + Copy>(value: &mut T) -> T {
    let prev = *value;
    *value += T::from(1);
    prev
}

/// Panics in debug builds, logs an error in release ones.
macro_rules! debug_panic {
    ( $($fmt_arg:tt)* ) => {
        if cfg!(debug_assertions) {
            panic!( $($fmt_arg)* );
        } else {
            log::error!($($fmt_arg)*);
        }
    };
}
pub(crate) use debug_panic;

/// Logs an error with where it was let go, and carries on without the value.
pub(crate) trait ResultExt {
    type Ok;

    fn log_err(self) -> Option<Self::Ok>;
}

impl<T, E: std::fmt::Debug> ResultExt for Result<T, E> {
    type Ok = T;

    #[track_caller]
    fn log_err(self) -> Option<T> {
        let caller = Location::caller();
        self.map_err(|error| log::error!("{caller}: {error:?}"))
            .ok()
    }
}
