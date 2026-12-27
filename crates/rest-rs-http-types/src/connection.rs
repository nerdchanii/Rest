use std::any::Any;
use std::sync::Arc;

use tokio::sync::watch;

/// What a request knows about its connection: handed to code that takes the
/// connection over (WebSocket) so it keeps counting against
/// `max_connections` and hears about shutdown.
#[derive(Clone)]
pub struct ConnectionGuard {
    /// Held, never read: dropping the last clone frees the slot.
    _slot: Option<Arc<dyn Any + Send + Sync>>,
    shutdown: watch::Receiver<bool>,
    secure: bool,
}

impl ConnectionGuard {
    /// `slot` is released when the last clone of the guard is dropped,
    /// `shutdown` turns `true` when the server starts to stop, and `secure`
    /// says whether the server itself encrypts the connection.
    pub fn new<S: Send + Sync + 'static>(
        slot: Option<Arc<S>>,
        shutdown: watch::Receiver<bool>,
        secure: bool,
    ) -> Self {
        Self {
            _slot: slot.map(|slot| slot as Arc<dyn Any + Send + Sync>),
            shutdown,
            secure,
        }
    }

    /// The connection is encrypted by this server.
    pub fn is_secure(&self) -> bool {
        self.secure
    }

    /// Completes when the server starts shutting down.
    pub async fn stopping(&mut self) {
        loop {
            if *self.shutdown.borrow() {
                return;
            }
            if self.shutdown.changed().await.is_err() {
                // The server is gone without announcing shutdown: nothing to wait for.
                return std::future::pending().await;
            }
        }
    }
}
