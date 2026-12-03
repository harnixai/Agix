//! Spawning onto tokio through one boxed future type. tokio compiles its
//! task machinery (poll, cancel, join, shutdown) once for every future type
//! it is handed; boxing first leaves one copy per output type instead of one
//! per call site, at the cost of one allocation per spawn. Production code
//! spawns only through here (`tests/guards/tests/spawn.rs`).

use std::future::Future;
use std::pin::Pin;

use tokio::runtime::Handle;
use tokio::task::{AbortHandle, JoinHandle, JoinSet};

type Boxed<T> = Pin<Box<dyn Future<Output = T> + Send + 'static>>;
type Work<T> = Box<dyn FnOnce() -> T + Send + 'static>;

/// `tokio::spawn`.
#[track_caller]
pub fn task<T: Send + 'static>(future: impl Future<Output = T> + Send + 'static) -> JoinHandle<T> {
    tokio::spawn(Box::pin(future) as Boxed<T>)
}

/// `handle.spawn`.
#[track_caller]
pub fn task_on<T: Send + 'static>(
    handle: &Handle,
    future: impl Future<Output = T> + Send + 'static,
) -> JoinHandle<T> {
    handle.spawn(Box::pin(future) as Boxed<T>)
}

/// `set.spawn`.
#[track_caller]
pub fn task_in<T: Send + 'static>(
    set: &mut JoinSet<T>,
    future: impl Future<Output = T> + Send + 'static,
) -> AbortHandle {
    set.spawn(Box::pin(future) as Boxed<T>)
}

/// `tokio::task::spawn_blocking`.
#[track_caller]
pub fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> JoinHandle<T> {
    tokio::task::spawn_blocking(Box::new(work) as Work<T>)
}

/// `handle.spawn_blocking`.
#[track_caller]
pub fn blocking_on<T: Send + 'static>(
    handle: &Handle,
    work: impl FnOnce() -> T + Send + 'static,
) -> JoinHandle<T> {
    handle.spawn_blocking(Box::new(work) as Work<T>)
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn each_way_of_spawning_runs_the_work() {
        let handle = tokio::runtime::Handle::current();
        let mut set = tokio::task::JoinSet::new();
        super::task_in(&mut set, async { 3 });
        assert_eq!(super::task(async { 1 }).await.unwrap(), 1);
        assert_eq!(super::task_on(&handle, async { 2 }).await.unwrap(), 2);
        assert_eq!(set.join_next().await.unwrap().unwrap(), 3);
        assert_eq!(super::blocking(|| 4).await.unwrap(), 4);
        assert_eq!(super::blocking_on(&handle, || 5).await.unwrap(), 5);
    }
}
