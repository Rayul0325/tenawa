//! Running several things at once, and reading files off the async threads.

use crate::tool::BoxFuture;
use std::future::poll_fn;
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

/// Run every future to its end, all at once, and give their results in the
/// order the futures were given.
pub(crate) async fn all<T>(mut futures: Vec<BoxFuture<'_, T>>) -> Vec<T> {
    let mut results: Vec<Option<T>> = futures.iter().map(|_| None).collect();
    poll_fn(|context| {
        let mut waiting = false;
        for (result, future) in results.iter_mut().zip(futures.iter_mut()) {
            if result.is_none() {
                match future.as_mut().poll(context) {
                    Poll::Ready(value) => *result = Some(value),
                    Poll::Pending => waiting = true,
                }
            }
        }
        if waiting { Poll::Pending } else { Poll::Ready(()) }
    })
    .await;
    results.into_iter().flatten().collect()
}

/// Run `work`, which reads files, on a thread of its own and wait for it.
///
/// `work` is handed a `stop` to ask now and then. It says `true` once
/// `time` has passed, or once nobody waits for the result any more (the
/// call was given up on); `work` then ends with what it has. `None` when
/// `work` broke.
pub(crate) async fn bounded<T, F>(time: Duration, work: F) -> Option<T>
where
    F: FnOnce(&dyn Fn() -> bool) -> T + Send + 'static,
    T: Send + 'static,
{
    // The thread holds a weak handle on `waiting`: it sees the moment the
    // handle is dropped, here or together with this future.
    let waiting = Arc::new(());
    let watched = Arc::downgrade(&waiting);
    let mut task = tokio::task::spawn_blocking(move || work(&|| watched.strong_count() == 0));
    match tokio::time::timeout(time, &mut task).await {
        Ok(joined) => joined.ok(),
        Err(_) => {
            drop(waiting);
            task.await.ok()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Work that goes on until it is told to stop (or, so that a broken
    /// `bounded` fails a test instead of hanging it, for a few seconds).
    /// Says whether it was told to stop.
    fn until_stopped(stop: &dyn Fn() -> bool) -> bool {
        for _ in 0..3_000 {
            if stop() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        false
    }

    #[tokio::test]
    async fn all_gives_the_results_in_the_order_given_whatever_finishes_first() {
        let slow: BoxFuture<'_, u32> = Box::pin(async {
            tokio::task::yield_now().await;
            tokio::task::yield_now().await;
            1
        });
        let fast: BoxFuture<'_, u32> = Box::pin(async { 2 });
        assert_eq!(all(vec![slow, fast]).await, [1, 2]);
        assert!(all::<u32>(Vec::new()).await.is_empty());
    }

    #[tokio::test]
    async fn work_that_finishes_in_time_is_never_told_to_stop() {
        let result = bounded(Duration::from_secs(60), |stop| (stop(), 7)).await;
        assert_eq!(result, Some((false, 7)));
    }

    #[tokio::test]
    async fn work_is_told_to_stop_when_its_time_is_up_and_what_it_has_is_kept() {
        assert_eq!(bounded(Duration::from_millis(5), until_stopped).await, Some(true));
    }

    #[tokio::test]
    async fn work_is_told_to_stop_when_nobody_waits_for_it_any_more() {
        let (ended, has_ended) = mpsc::channel();
        let waiting = bounded(Duration::from_secs(3600), move |stop| {
            let _ = ended.send(until_stopped(stop));
        });
        // Give up on the call long before its time is up.
        assert!(tokio::time::timeout(Duration::from_millis(20), waiting).await.is_err());
        assert_eq!(has_ended.recv_timeout(Duration::from_secs(30)), Ok(true));
    }

    #[tokio::test]
    async fn work_that_breaks_gives_nothing() {
        let result: Option<u32> = bounded(Duration::from_secs(60), |_| panic!("broken on purpose")).await;
        assert_eq!(result, None);
    }
}
