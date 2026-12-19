//! One model request at a time; a bounded number of requests may wait.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

pub struct ModelQueue {
    sem: Arc<Semaphore>,
    max_waiting: usize,
    waiting: AtomicUsize,
    pub served: AtomicU64,
    pub rejected: AtomicU64,
}

/// Held while a request runs (including its whole streamed response).
pub struct Slot {
    _permit: OwnedSemaphorePermit,
}

#[derive(Debug, PartialEq)]
pub struct QueueFull;

/// Decrements the waiting counter even when the client disconnects while queued.
struct WaitGuard<'a>(&'a AtomicUsize);
impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl ModelQueue {
    pub fn new(max_waiting: usize) -> Arc<Self> {
        Arc::new(Self {
            sem: Arc::new(Semaphore::new(1)),
            max_waiting,
            waiting: AtomicUsize::new(0),
            served: AtomicU64::new(0),
            rejected: AtomicU64::new(0),
        })
    }

    pub async fn acquire(&self) -> Result<Slot, QueueFull> {
        if let Ok(p) = self.sem.clone().try_acquire_owned() {
            self.served.fetch_add(1, Ordering::Relaxed);
            return Ok(Slot { _permit: p });
        }
        if self.waiting.fetch_add(1, Ordering::SeqCst) >= self.max_waiting {
            self.waiting.fetch_sub(1, Ordering::SeqCst);
            self.rejected.fetch_add(1, Ordering::Relaxed);
            return Err(QueueFull);
        }
        let _guard = WaitGuard(&self.waiting);
        let p = self.sem.clone().acquire_owned().await.expect("semaphore never closed");
        self.served.fetch_add(1, Ordering::Relaxed);
        Ok(Slot { _permit: p })
    }

    pub fn active(&self) -> usize {
        1 - self.sem.available_permits()
    }

    pub fn waiting(&self) -> usize {
        self.waiting.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn serializes_and_rejects_when_full() {
        let q = ModelQueue::new(2);
        let first = q.acquire().await.unwrap();
        assert_eq!(q.active(), 1);

        let q1 = Arc::clone(&q);
        let w1 = tokio::spawn(async move { q1.acquire().await.map(|_| ()) });
        let q2 = Arc::clone(&q);
        let w2 = tokio::spawn(async move { q2.acquire().await.map(|_| ()) });
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(q.waiting(), 2);

        // third waiter: queue full
        assert_eq!(q.acquire().await.err(), Some(QueueFull));
        assert_eq!(q.rejected.load(Ordering::Relaxed), 1);

        drop(first);
        w1.await.unwrap().unwrap();
        w2.await.unwrap().unwrap();
        assert_eq!(q.waiting(), 0);
        assert_eq!(q.active(), 0);
        assert_eq!(q.served.load(Ordering::Relaxed), 3);
    }

    #[tokio::test]
    async fn cancelled_waiter_frees_its_place() {
        let q = ModelQueue::new(1);
        let _busy = q.acquire().await.unwrap();
        let q1 = Arc::clone(&q);
        let waiter = tokio::spawn(async move { q1.acquire().await.map(|_| ()) });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(q.waiting(), 1);
        waiter.abort(); // client went away
        let _ = waiter.await;
        assert_eq!(q.waiting(), 0);
    }
}
