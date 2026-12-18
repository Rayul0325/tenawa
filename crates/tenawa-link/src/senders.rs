//! Typing an alert into a `terminal` target, whichever computer its
//! session lives on.

use crate::hub::Hub;
use crate::member::typed;
use std::sync::Arc;
use tenawa_alerts::TerminalSender;
use tenawa_core::ErrorCode;
use tenawa_store::DeliveryError;
use tenawa_tools::BoxFuture;

/// The main computer's terminal sender: a session of this computer is
/// typed into here, one of a joined computer through that computer, which
/// looks at the session right before typing (never into one that waits
/// for an answer, never into one that reports no status).
#[derive(Clone)]
pub struct LinkedTerminalSender {
    hub: Hub,
    here: Arc<dyn TerminalSender>,
}

impl std::fmt::Debug for LinkedTerminalSender {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("LinkedTerminalSender").finish_non_exhaustive()
    }
}

impl LinkedTerminalSender {
    /// `here` types into this computer's own sessions.
    pub fn new(hub: Hub, here: Arc<dyn TerminalSender>) -> LinkedTerminalSender {
        LinkedTerminalSender { hub, here }
    }
}

impl TerminalSender for LinkedTerminalSender {
    fn type_into<'a>(
        &'a self,
        host: &'a str,
        session: &'a str,
        text: &'a str,
    ) -> BoxFuture<'a, Result<(), DeliveryError>> {
        Box::pin(async move {
            if host == self.hub.this().host() {
                return self.here.type_into(host, session, text).await;
            }
            match self.hub.type_on(host, session, text).await {
                Ok(answer) => typed(&answer),
                Err(error) => Err(match error.code {
                    ErrorCode::Timeout => DeliveryError::Timeout,
                    // No longer one of the computers: its session is gone with it.
                    ErrorCode::HostUnknown => DeliveryError::Gone,
                    ErrorCode::HostUnavailable => DeliveryError::Unreachable,
                    _ => DeliveryError::Failed,
                }),
            }
        })
    }
}
