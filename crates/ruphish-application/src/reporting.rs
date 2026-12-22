//! Authorized reporting snapshots and integration boundaries.
use crate::{auth::Identity, resources::Error};
/// Canonical identities shared by reporting boundaries.
pub use ruphish_domain::{
    campaign::{CampaignStatus, DeliveryState},
    events::{Kind, RecordedKind},
    reporting::{
        CampaignId, Mode, Observations, ParticipantId, ParticipantReference, Pseudonym,
        RecipientId, RecipientSort, Source,
    },
};

/// A campaign participant's stored identity, as the storage provider resolved it from the
/// recipient association. An operation on a recipient resolves it once and uses it for every
/// write, so it never addresses the participant through the audience row again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Participant {
    campaign: CampaignId,
    id: ParticipantId,
}
impl Participant {
    /// The participant `id` of `campaign`, read from the recipient association.
    pub const fn resolved(campaign: CampaignId, id: ParticipantId) -> Self {
        Self { campaign, id }
    }
    /// Owning campaign.
    pub const fn campaign(self) -> CampaignId {
        self.campaign
    }
    /// Stored participant identity.
    pub const fn id(self) -> ParticipantId {
        self.id
    }
}

/// One query owns filter semantics across tables, charts and exports.
#[derive(Clone)]
pub struct Filter {
    /// Exact recipient row identity of an identified campaign, never an email supplied as
    /// authorization.
    pub recipient: Option<i64>,
    /// Selected recipient identities of an identified campaign, intersected with the
    /// single-recipient filter.
    pub recipients: Vec<i64>,
    /// Exact participant of a pseudonymous campaign.
    pub participant: Option<ParticipantReference>,
    /// Selected participants of a pseudonymous campaign, intersected with the
    /// single-participant filter.
    pub participants: Vec<ParticipantReference>,
    /// Inclusive UTC Unix seconds.
    pub from: Option<i64>,
    /// Exclusive UTC Unix seconds.
    pub until: Option<i64>,
    /// Select recipients with any of these event types in the time/source scope.
    /// Retain all scoped event types for those recipients; empty means no event selection.
    pub event: Vec<ruphish_domain::events::Kind>,
    /// Case-insensitive substring of the identity reporting shows: name or email when
    /// identified, participant label or reference when pseudonymous.
    pub search: String,
    /// Report source, or no restriction.
    pub source: Option<Source>,
    /// Event ordering before pagination.
    pub event_sort: ruphish_domain::reporting::EventSort,
    /// Event direction, independent of recipient ordering.
    pub event_order: ruphish_domain::reporting::SortDirection,
    /// Recipient ordering before pagination; absent orders by the mode's identity column.
    pub sort: Option<RecipientSort>,
    /// Sort direction; equal values always use ascending recipient identity.
    pub order: ruphish_domain::reporting::SortDirection,
    /// Pagination offset, bounded at the boundary.
    pub offset: usize,
    /// Requested rows (1..200).
    pub limit: usize,
}
impl Filter {
    /// Validate query bounds shared by every provider before opening a snapshot.
    pub fn validate(&self) -> Result<(), Error> {
        if !ruphish_domain::reporting::valid_window(self.from, self.until, self.limit)
            || self.offset > 1_000_000
            || self.search.len() > 256
            || self.recipients.len() > 200
            || self.participants.len() > 200
            || self.recipients.iter().any(|id| *id <= 0)
        {
            return Err(Error::Invalid("analysis_invalid_filter".into()));
        }
        Ok(())
    }
    /// Reject selectors and columns that belong to the other reporting mode, so a pseudonymous
    /// report never accepts a recipient identity as a hidden selector.
    pub fn validate_for(&self, mode: Mode) -> Result<(), Error> {
        let foreign = match mode {
            Mode::Identified => self.participant.is_some() || !self.participants.is_empty(),
            Mode::Pseudonymous => self.recipient.is_some() || !self.recipients.is_empty(),
        };
        if foreign || self.sort.is_some_and(|sort| !sort.available(mode)) {
            return Err(Error::Invalid("analysis_invalid_filter".into()));
        }
        Ok(())
    }
    /// The recipient ordering a report of `mode` applies.
    pub fn sort_for(&self, mode: Mode) -> RecipientSort {
        self.sort.unwrap_or(RecipientSort::default_for(mode))
    }
}
impl Default for Filter {
    fn default() -> Self {
        Self {
            recipient: None,
            recipients: Vec::new(),
            participant: None,
            participants: Vec::new(),
            from: None,
            until: None,
            event: Vec::new(),
            search: String::new(),
            source: None,
            offset: 0,
            limit: 0,
            sort: None,
            order: Default::default(),
            event_sort: Default::default(),
            event_order: ruphish_domain::reporting::SortDirection::Desc,
        }
    }
}
/// Safe event data; no arbitrary payload or network identity. `S` is how the reporting mode
/// refers to the event's participant.
#[derive(Clone)]
pub struct Event<S> {
    /// Who the event belongs to, as the reporting mode may present it.
    pub subject: S,
    /// Whether an operator has changed the event values since creation.
    pub edited: bool,
    /// Durable event identity.
    pub id: i64,
    /// Normalized UTC timestamp.
    pub time: String,
    /// Recognized event name, or historical event name.
    pub kind: RecordedKind,
    /// Provenance of the observation.
    pub source: Source,
    /// Presence only; absence is distinct from false.
    pub password_present: Option<bool>,
    /// Username presence, when explicitly recorded; never inferred.
    pub username_present: Option<bool>,
}
/// Identified reporting's view of an event's subject.
#[derive(Clone)]
pub struct Addressed {
    /// Associated recipient identity if resolvable.
    pub recipient_id: Option<i64>,
    /// Operator-supplied addressing identity; empty for campaign-wide events.
    pub email: String,
    /// Immutable coarse request categories; absent for historical or non-client observations.
    pub client: Option<ruphish_domain::events::client_info::Info>,
}
/// Identified reporting's view of a recipient row.
#[derive(Clone)]
pub struct Person {
    /// Persistent result identity.
    pub id: i64,
    /// Address from campaign audience.
    pub email: String,
    /// Display name from campaign audience.
    pub name: String,
    /// Original first name from the campaign audience.
    pub first_name: String,
    /// Original last name from the campaign audience.
    pub last_name: String,
    /// Original position from the campaign audience.
    pub position: String,
}
/// One reported participant: identity as the mode presents it, with delivery and observations
/// kept separate.
#[derive(Clone)]
pub struct Recipient<S> {
    /// Who the row belongs to, as the reporting mode may present it.
    pub subject: S,
    /// Delivery due time in UTC seconds: scheduled, next retry, or last outcome.
    pub send_date: i64,
    /// Latest recorded event in UTC seconds, or the campaign creation time; independent of
    /// the selected event window.
    pub modified_date: Option<i64>,
    /// Current transport outcome, not inferred from engagement.
    pub delivery: DeliveryState,
    /// Counts in the selected window: accepted, opened, clicked, submitted, reported.
    pub counts: [i64; 5],
}
/// The current table pages, typed by the campaign's reporting mode. A pseudonymous page holds
/// no recipient identity, so nothing can leak by forgetting to erase it.
#[derive(Clone)]
pub enum Rows {
    /// Recipients and events with their audience identity.
    Identified {
        /// Current recipient page.
        recipients: Vec<Recipient<Person>>,
        /// Current event page.
        events: Vec<Event<Addressed>>,
    },
    /// Participants and events by pseudonym; campaign-wide events have none.
    Pseudonymous {
        /// Current participant page.
        participants: Vec<Recipient<Pseudonym>>,
        /// Current event page.
        events: Vec<Event<Option<Pseudonym>>>,
    },
}
/// Borrowed recipient and event pages of an identified campaign.
pub type IdentifiedRows<'a> = (&'a [Recipient<Person>], &'a [Event<Addressed>]);
impl Rows {
    /// The identified recipient and event pages; none for a pseudonymous report.
    pub fn identified(&self) -> Option<IdentifiedRows<'_>> {
        match self {
            Self::Identified { recipients, events } => Some((recipients, events)),
            Self::Pseudonymous { .. } => None,
        }
    }
}
/// Time-bucketed observed event counts.
pub struct Bucket {
    /// UTC bucket start.
    pub time: i64,
    /// Accepted, opened, clicked, submitted and reported observations.
    pub counts: [i64; 5],
}
/// Consistent authorized snapshot, with bounded table pages.
pub struct Analysis {
    /// Whether this campaign collects email-open observations.
    pub track_opens: bool,
    /// First observed UTC second per metric, before pagination; absent without valid evidence.
    pub first_observed: [Option<i64>; 5],
    /// Latest observed UTC second per metric, before pagination.
    pub last_observed: [Option<i64>; 5],

    /// Campaign identifier.
    pub id: i64,
    /// Campaign display name.
    pub name: String,
    /// Lifecycle state.
    pub status: CampaignStatus,
    /// Snapshot time in UTC Unix seconds.
    pub as_of: i64,
    /// Campaign audience, before filters.
    pub audience: i64,
    /// Distinct recipients for each observed event type in this filter.
    pub unique: [i64; 5],
    /// Cumulative distinct-recipient progression from matching observations.
    /// Separate from raw unique counts, totals, chart buckets and exports.
    pub progression: [i64; 5],
    /// Recorded event totals for each observed event type.
    pub totals: [i64; 5],
    /// Matching recipients or participants, before pagination.
    pub recipient_total: i64,
    /// Matching events, before pagination.
    pub event_total: i64,
    /// Current recipient and event pages.
    pub rows: Rows,
    /// Bounded chart buckets.
    pub buckets: Vec<Bucket>,
    /// Cumulative distinct participants per action in the selected window.
    pub participant_buckets: Vec<Bucket>,
    /// Width of each chart interval in seconds, always a whole number of minutes.
    pub bucket_seconds: i64,
}
/// Generated download with bounded materialization, independent of a live SQL connection.
pub struct Download {
    /// Fixed safe media type.
    pub content_type: &'static str,
    /// Fixed safe file extension.
    pub extension: &'static str,
    /// Generated bytes; enforced export limits bound allocation.
    pub bytes: Vec<u8>,
}
#[async_trait::async_trait]
/// Reporting persistence and export use cases.
pub trait Repository: Send + Sync {
    /// Read observed metrics and bounded rows under one authorized snapshot.
    async fn analysis(&self, caller: Identity, id: i64, filter: Filter) -> Result<Analysis, Error>;
    /// Export a consistent authorized snapshot, never a client-provided dataset.
    async fn export(
        &self,
        caller: Identity,
        id: i64,
        filter: Filter,
        format: &str,
        scope: &str,
    ) -> Result<Download, Error>;
}

/// Provider-owned consistent read; materialization limits apply before returning data.
#[async_trait::async_trait]
pub trait Snapshots: Send + Sync {
    /// Load an authorized analysis, expanding rows only for a bounded export.
    async fn snapshot(
        &self,
        caller: Identity,
        id: i64,
        filter: &Filter,
        export: bool,
    ) -> Result<Analysis, Error>;
}

/// Shared ordering direction exposed to application consumers.
pub use ruphish_domain::reporting::SortDirection;
