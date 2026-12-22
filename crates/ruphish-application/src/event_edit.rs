//! Shared, transactional reads and changes of one participant's event rows.
//!
//! Both reporting modes address events by campaign and participant reference, never by recipient.
use crate::{auth::Identity, reporting::ParticipantReference, resources::Error};
pub use ruphish_domain::events::edit::*;

/// One page of a participant's events, newest first.
pub struct History {
    /// At most 100 events, descending by event ID.
    pub events: Vec<Recorded>,
    /// Exclusive upper bound for an older page.
    pub next_event: Option<i64>,
}
/// One event row with its closed, sanitized metadata.
pub struct Recorded {
    /// Current values, origin and edit state; client metadata only when reporting is identified.
    pub record: Record,
    /// Sanitized string-encoded metadata.
    pub details: String,
}

/// Storage owns authorization, row conflicts and atomic event writes.
#[async_trait::async_trait]
pub trait Repository: Send + Sync {
    /// Read a bounded page of one participant's events after authorization.
    async fn participant_events(
        &self,
        caller: Identity,
        campaign: i64,
        participant: &ParticipantReference,
        before: Option<i64>,
    ) -> Result<History, Error>;
    /// Create, update or delete one event without participant-event webhooks.
    async fn change_event(
        &self,
        caller: Identity,
        campaign: i64,
        participant: &ParticipantReference,
        change: Change,
        now: i64,
    ) -> Result<Outcome, Error>;
}
