//! Background jobs of the service and the signal that ends them.
//!
//! A [`Job`] is a name and a future. The service runs every job the
//! assembly hands it and, when it shuts down, raises the [`Shutdown`] signal
//! and waits for the jobs to end. A job that has not ended a few seconds
//! later is dropped where it stands.
//!
//! The signal is raised for one of two reasons: the service stops, or it
//! puts itself together anew because this computer's place among the
//! computers changed ([`ShutdownTrigger::raise_to_start_over`]). Jobs end
//! either way; what is still answering a call may tell the two apart
//! ([`Shutdown::starts_over`]).

use crate::upkeep::Log;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;
use tokio::sync::watch;
use tokio::task::JoinSet;

/// The signal that the service is shutting down. Cheap to clone; every job
/// keeps its own copy.
#[derive(Debug, Clone)]
pub struct Shutdown {
    raised: watch::Receiver<Raised>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Raised {
    No,
    /// The service stops.
    Stopping,
    /// The service goes on, put together anew.
    StartingOver,
}

/// The side that raises a [`Shutdown`].
#[derive(Debug)]
pub struct ShutdownTrigger {
    raise: watch::Sender<Raised>,
}

impl Shutdown {
    /// A signal and the trigger that raises it.
    pub fn new() -> (ShutdownTrigger, Shutdown) {
        let (raise, raised) = watch::channel(Raised::No);
        (ShutdownTrigger { raise }, Shutdown { raised })
    }

    /// Whether the service is shutting down.
    pub fn is_raised(&self) -> bool {
        *self.raised.borrow() != Raised::No
    }

    /// Whether the signal was raised because the service puts itself
    /// together anew: the process goes on, and so may a call that is still
    /// being answered.
    pub fn starts_over(&self) -> bool {
        *self.raised.borrow() == Raised::StartingOver
    }

    /// Wait until the service shuts down. (Also ends when the service is
    /// gone without having said so.)
    pub async fn raised(&mut self) {
        let _ = self.raised.wait_for(|raised| *raised != Raised::No).await;
    }

    /// Sleep for `time`, or less when the service shuts down meanwhile.
    /// Returns whether to go on (`false`: shutting down).
    pub async fn pause(&mut self, time: Duration) -> bool {
        tokio::select! {
            () = tokio::time::sleep(time) => !self.is_raised(),
            () = self.raised() => false,
        }
    }

    /// Run `work` until it ends or the service shuts down, whichever is
    /// first. For a future that knows nothing about shutting down.
    pub async fn stop<T>(&mut self, work: impl Future<Output = T>) -> Option<T> {
        tokio::select! {
            done = work => Some(done),
            () = self.raised() => None,
        }
    }
}

impl ShutdownTrigger {
    /// Tell every job to end: the service stops.
    pub fn raise(&self) {
        self.raise.send_replace(Raised::Stopping);
    }

    /// Tell every job to end because the service puts itself together anew.
    pub fn raise_to_start_over(&self) {
        self.raise.send_replace(Raised::StartingOver);
    }
}

/// One background job of the service: a future that ends when the service
/// shuts down.
pub struct Job {
    /// What the job is, for the service's own messages.
    pub name: &'static str,
    /// The work. It must end soon after the [`Shutdown`] it was built with
    /// is raised.
    pub work: Pin<Box<dyn Future<Output = ()> + Send + 'static>>,
}

impl Job {
    /// A job that runs `work`.
    pub fn new(name: &'static str, work: impl Future<Output = ()> + Send + 'static) -> Job {
        Job { name, work: Box::pin(work) }
    }

    /// The same job, watched. A job is to last until `shutdown` is raised:
    /// when its work is over before that, `ended_early` is told the job's
    /// name and whether the work broke (`true`: it panicked, or was
    /// dropped where it stood) or simply returned (`false`).
    pub fn watched(
        self,
        shutdown: &Shutdown,
        ended_early: impl FnOnce(&'static str, bool) + Send + 'static,
    ) -> Job {
        let Job { name, work } = self;
        let watch = Watch { name, shutdown: shutdown.clone(), broke: true, tell: Some(ended_early) };
        Job::new(name, async move {
            // The whole watch lives in this work, and goes when the work does.
            let mut watch = watch;
            work.await;
            watch.broke = false;
        })
    }
}

/// Tells when the work of a job is over before the service shuts down.
/// (When it is dropped: also when the work panics.)
struct Watch<F: FnOnce(&'static str, bool)> {
    name: &'static str,
    shutdown: Shutdown,
    broke: bool,
    tell: Option<F>,
}

impl<F: FnOnce(&'static str, bool)> Drop for Watch<F> {
    fn drop(&mut self) {
        if !self.shutdown.is_raised()
            && let Some(tell) = self.tell.take()
        {
            tell(self.name, self.broke);
        }
    }
}

impl std::fmt::Debug for Job {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Job").field("name", &self.name).finish_non_exhaustive()
    }
}

/// Let the calls that are under way finish and answer, for at most
/// `bound`; what still runs then is dropped (and said, when there is a log
/// to say it to).
pub async fn finish_calls(mut connections: JoinSet<()>, bound: Duration, log: Option<Log>) {
    let drained = async { while connections.join_next().await.is_some() {} };
    if tokio::time::timeout(bound, drained).await.is_err() {
        if let Some(log) = log {
            log.line(
                "a call that was under way when this computer's place changed did not end in time and was dropped",
            );
        }
        connections.shutdown().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_pause_lasts_its_time_unless_the_service_shuts_down() {
        let (trigger, mut shutdown) = Shutdown::new();
        assert!(!shutdown.is_raised());
        let started = tokio::time::Instant::now();
        assert!(shutdown.pause(Duration::from_secs(5)).await, "nothing was raised: go on");
        assert_eq!(started.elapsed(), Duration::from_secs(5));

        let mut waiting = shutdown.clone();
        let paused = tokio::spawn(async move { waiting.pause(Duration::from_secs(3600)).await });
        tokio::time::sleep(Duration::from_secs(1)).await;
        trigger.raise();
        assert!(!paused.await.unwrap(), "raised: stop");
        assert!(shutdown.is_raised());
        // Once raised, every pause ends at once.
        let started = tokio::time::Instant::now();
        assert!(!shutdown.pause(Duration::from_secs(3600)).await);
        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    #[tokio::test(start_paused = true)]
    async fn work_that_knows_no_shutdown_is_stopped_by_it() {
        let (trigger, mut shutdown) = Shutdown::new();
        assert_eq!(shutdown.stop(async { 7 }).await, Some(7));
        trigger.raise();
        assert_eq!(shutdown.stop(std::future::pending::<u8>()).await, None);
    }

    #[tokio::test(start_paused = true)]
    async fn a_service_that_starts_over_ends_its_jobs_and_says_that_it_goes_on() {
        let (trigger, mut shutdown) = Shutdown::new();
        assert!(!shutdown.starts_over());
        trigger.raise_to_start_over();
        shutdown.raised().await;
        assert!(shutdown.is_raised() && shutdown.starts_over());
        assert!(!shutdown.pause(Duration::from_secs(3600)).await, "jobs end as for a stop");

        let (trigger, shutdown) = Shutdown::new();
        trigger.raise();
        assert!(shutdown.is_raised() && !shutdown.starts_over(), "a stop is no starting over");
    }

    #[tokio::test(start_paused = true)]
    async fn a_trigger_that_is_gone_ends_the_wait_too() {
        let (trigger, mut shutdown) = Shutdown::new();
        drop(trigger);
        shutdown.raised().await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_job_whose_work_is_over_before_the_service_shuts_down_is_told() {
        use std::sync::{Arc, Mutex};
        let told: Arc<Mutex<Vec<(&'static str, bool)>>> = Arc::default();
        let (trigger, shutdown) = Shutdown::new();
        let watched = |job: Job| {
            let told = told.clone();
            tokio::spawn(
                job.watched(&shutdown, move |name, broke| told.lock().unwrap().push((name, broke))).work,
            )
        };
        // One returns although nothing was raised, one breaks, and two do
        // what a job is to do: they last until the signal.
        let returns = watched(Job::new("returns", async {}));
        let breaks = watched(Job::new("breaks", async { panic!("the job broke (this test wants it to)") }));
        let mut stop = shutdown.clone();
        let lasts = watched(Job::new("lasts", async move { stop.raised().await }));
        let never = watched(Job::new("never ends", std::future::pending()));
        returns.await.unwrap();
        assert!(breaks.await.unwrap_err().is_panic());
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(*told.lock().unwrap(), [("returns", false), ("breaks", true)]);

        // The service shuts down: a job that ends now, or is dropped where
        // it stands because it did not, ended as it should.
        trigger.raise();
        lasts.await.unwrap();
        never.abort();
        assert!(never.await.unwrap_err().is_cancelled());
        let told = told.lock().unwrap().clone();
        assert_eq!(told.len(), 2, "{told:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn calls_under_way_get_the_time_they_are_given_and_are_dropped_after_it() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let bound = Duration::from_secs(405);
        let (answered, cut_short) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let mut calls = JoinSet::new();
        let done = answered.clone();
        calls.spawn(async move {
            tokio::time::sleep(Duration::from_secs(90)).await;
            done.store(true, Ordering::SeqCst);
        });
        let never = cut_short.clone();
        calls.spawn(async move {
            tokio::time::sleep(bound * 3).await;
            never.store(true, Ordering::SeqCst);
        });
        let started = tokio::time::Instant::now();
        finish_calls(calls, bound, None).await;
        assert!(answered.load(Ordering::SeqCst), "a call of a minute and a half got its answer");
        assert_eq!(started.elapsed(), bound);
        tokio::time::sleep(bound * 3).await;
        assert!(!cut_short.load(Ordering::SeqCst), "one that never ends was let go");
    }
}
