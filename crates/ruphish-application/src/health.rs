//! Operational readiness, independent of HTTP and concrete database providers.

use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use std::time::Duration;
use tokio::sync::Semaphore;

/// Read-only access to the application's actual storage, including pool acquisition.
#[async_trait::async_trait]
pub trait Storage: Send + Sync {
    /// Check the application schema without reading credentials or participant data.
    async fn check(&self) -> Result<(), crate::storage::Error>;
}

const STARTING: u8 = 0;
const SERVING: u8 = 1;
const DRAINING: u8 = 2;
const CHECK_TIMEOUT: Duration = Duration::from_secs(1);

/// Bounded operational reasons for an unavailable readiness probe.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, thiserror::Error)]
pub enum NotReady {
    /// Required tasks have not all started.
    #[error("starting")]
    Starting,
    /// Shutdown has begun.
    #[error("draining")]
    Draining,
    /// Another probe owns the single storage-check permit.
    #[error("busy")]
    Busy,
    /// The storage check exceeded its deadline.
    #[error("timeout")]
    Timeout,
    /// The database could not confirm access to application storage.
    #[error("storage")]
    Storage,
}

/// One readiness owner shared by the supervisor and all enabled listeners.
#[derive(Clone)]
pub struct Service(Arc<State>);

struct State {
    lifecycle: AtomicU8,
    capacity: Semaphore,
    storage: Arc<dyn Storage>,
}

impl Service {
    /// Start unavailable until the supervisor has started every required task.
    pub fn new(storage: Arc<dyn Storage>) -> Self {
        Self(Arc::new(State {
            lifecycle: AtomicU8::new(STARTING),
            capacity: Semaphore::new(1),
            storage,
        }))
    }

    /// Called by the supervisor after initialization and required task startup.
    /// A shutdown decision cannot be reversed by a late startup notification.
    pub fn started(&self) {
        let _ = self.0.lifecycle.compare_exchange(
            STARTING,
            SERVING,
            Ordering::SeqCst,
            Ordering::SeqCst,
        );
    }

    /// Called before cancelling tasks or draining listeners, on every exit path.
    pub fn draining(&self) {
        self.0.lifecycle.store(DRAINING, Ordering::SeqCst);
    }

    fn serving(&self) -> Result<(), NotReady> {
        match self.0.lifecycle.load(Ordering::SeqCst) {
            STARTING => Err(NotReady::Starting),
            SERVING => Ok(()),
            _ => Err(NotReady::Draining),
        }
    }

    /// Bound probe work without queueing behind another probe or caching success.
    pub async fn ready(&self) -> Result<(), NotReady> {
        self.serving()?;
        let _permit = self.0.capacity.try_acquire().map_err(|_| NotReady::Busy)?;
        let result = tokio::time::timeout(CHECK_TIMEOUT, self.0.storage.check()).await;
        self.serving()?;
        result
            .map_err(|_| NotReady::Timeout)?
            .map_err(|_| NotReady::Storage)
    }
}
