//! Campaign transactions and durable execution interfaces.

pub mod directory;
pub mod drafts;
pub mod idempotency;
pub mod preparation;

use crate::{
    auth::Identity,
    delivery::MessageInput,
    reporting::{Mode, ParticipantReference, Pseudonym},
    resources::{Error, Resource},
};
use ruphish_domain::campaign::state::{
    validate_sending_command, CampaignStatus, SendingDesiredState, SendingHold, SendingHoldOutcome,
};
pub use ruphish_domain::campaign::*;

/// Shared resource identity and optional reviewed revision.
#[derive(Clone, Default)]
pub struct Selection {
    /// Persistent resource identity; zero is an incomplete selection.
    pub id: i64,
    /// Reviewed modification timestamp, checked again in the launch transaction.
    pub revision: Option<String>,
}
/// Open tracking and destination choices resolved once per campaign.
#[derive(Clone)]
pub struct Overrides {
    /// Whether email-open observations are enabled for this campaign.
    pub track_opens: bool,
    /// Explicit empty string clears the default redirect.
    pub redirect_url: Option<String>,
    /// Selected shared learning page; custom redirect must be empty when present.
    pub learning_page_id: Option<i64>,
}
impl Default for Overrides {
    fn default() -> Self {
        Self {
            track_opens: true,
            redirect_url: None,
            learning_page_id: None,
        }
    }
}

/// Normalized campaign input, with no caller-controlled ownership or result IDs.
#[derive(Clone, Default)]
pub struct Create {
    /// Reviewed learning content revision, checked at launch when selected.
    pub learning_revision: Option<String>,
    /// Human-readable campaign name; duplicates remain allowed.
    pub name: String,
    /// Ordered group selections establish duplicate precedence.
    pub groups: Vec<Selection>,
    /// Email content selection.
    pub template: Selection,
    /// Landing-page selection.
    pub page: Selection,
    /// Transport selection.
    pub profile: Selection,
    /// Public URL template.
    pub url: String,
    /// UTC launch seconds; omission means transaction creation time.
    pub launch: Option<i64>,
    /// UTC end of initial distribution, not a retry deadline.
    pub send_by: Option<i64>,
    /// Optional campaign capture/redirect overrides.
    pub policy: Overrides,
    /// Caller-scoped launch key and canonical request digest.
    pub idempotency: Option<(String, String)>,
    /// Reporting identity mode, fixed with the audience.
    pub reporting: Mode,
}
/// Immutable selection metadata retained after consuming a group's recipients.
pub struct PreparedGroup {
    /// Reviewed configuration revision.
    pub revision: i64,
    /// Owned group identity.
    pub id: i64,
    /// Display name at preparation time.
    pub name: String,
    /// Revision checked in the selection transaction.
    pub modified_date: String,
    /// Original row count, including duplicates, for review totals.
    pub recipient_count: usize,
}

/// Resolved, reviewable resource input and unique audience.
pub struct Prepared {
    /// Selected learning content in the same selection transaction.
    pub learning: Option<Resource>,
    /// Verified domain resolved in the same resource-selection transaction.
    pub domain_id: i64,
    /// Number of overlapping entries whose recipient attributes conflict.
    pub conflict_count: usize,
    /// First one hundred conflicting pairs, with retained attributes first.
    pub conflicts: Vec<(crate::resources::Recipient, crate::resources::Recipient)>,
    /// Group metadata in selection order; audience rows have one owner below.
    pub groups: Vec<PreparedGroup>,
    /// Resolved email template.
    pub template: Resource,
    /// Resolved landing page.
    pub page: Resource,
    /// Resolved sending profile.
    pub profile: Resource,
    /// Actual unique recipients in first-encounter order.
    pub recipients: Vec<crate::resources::Recipient>,
    /// Effective campaign settings, independent of later page changes.
    pub policy: InteractionPolicy,
    /// Effective first due time.
    pub launch: i64,
}
/// Campaign recipient with its delivery; status and dates are derived by [`Campaign::progress`].
pub struct RecipientResult {
    /// Stable campaign-recipient identity.
    pub id: i64,
    /// Public opaque recipient identifier.
    pub rid: String,
    /// Immutable campaign recipient attributes.
    pub recipient: crate::resources::Recipient,
    /// Current state of the recipient's delivery, the only delivery authority.
    pub delivery: DeliveryState,
    /// Scheduled, next or last delivery time in UTC seconds.
    pub due: i64,
}
/// One pseudonymous campaign's participant with its delivery; it carries no recipient identity.
pub struct ParticipantResult {
    /// How reporting presents the participant.
    pub participant: Pseudonym,
    /// Current state of the participant's delivery.
    pub delivery: DeliveryState,
    /// Scheduled, next or last delivery time in UTC seconds.
    pub due: i64,
}
/// One audience member's Gophish-compatible progress, derived from its delivery and recorded
/// events.
pub struct Progress {
    /// Current state of the member's delivery.
    pub delivery: DeliveryState,
    /// Engagement evidence from the member's events.
    pub evidence: ruphish_domain::reporting::Observations,
    /// Legacy result status from [`recipient_status`].
    pub status: &'static str,
    /// Delivery due time in UTC seconds.
    pub send_date: i64,
    /// Latest recorded event of the member in UTC seconds, or the campaign creation time.
    pub modified_date: Option<i64>,
}
/// Committed identified campaign history, with string-encoded legacy detail JSON.
pub struct Event {
    /// Immutable coarse request categories; absent for historical or non-client observations.
    pub client: Option<ruphish_domain::events::client_info::Info>,
    /// Stable recipient identity; unknown for ambiguous historical observations.
    pub recipient_id: Option<i64>,
    /// Stable internal cursor.
    pub id: i64,
    /// Recipient mailbox or empty campaign-wide event.
    pub email: String,
    /// Event time.
    pub time: String,
    /// Legacy event name.
    pub message: String,
    /// Legacy string-encoded JSON.
    pub details: String,
}
/// Committed pseudonymous campaign history, without identity or client metadata.
pub struct ParticipantEvent {
    /// The participant, or none for campaign-wide events.
    pub participant: Option<Pseudonym>,
    /// Stable internal cursor.
    pub id: i64,
    /// Event time.
    pub time: String,
    /// Legacy event name.
    pub message: String,
    /// Legacy string-encoded JSON.
    pub details: String,
}
/// A campaign's audience and history, typed by its reporting mode. A pseudonymous audience is
/// read without recipient identity, so nothing can leak by forgetting to erase it.
pub enum Audience {
    /// Recipients and events with their audience identity.
    Identified {
        /// Recipient snapshots and public progression.
        recipients: Vec<RecipientResult>,
        /// Ordered committed history.
        events: Vec<Event>,
    },
    /// Participants and events by pseudonym.
    Pseudonymous {
        /// Participants in allocation order.
        participants: Vec<ParticipantResult>,
        /// Ordered committed history.
        events: Vec<ParticipantEvent>,
    },
}
impl Audience {
    /// The reporting mode this audience was read in.
    pub fn mode(&self) -> Mode {
        match self {
            Self::Identified { .. } => Mode::Identified,
            Self::Pseudonymous { .. } => Mode::Pseudonymous,
        }
    }
}
/// Shared campaign with frozen authored content and immutable audience.
pub struct Campaign {
    /// Server-assigned creator and last-editor attribution.
    pub attribution: ruphish_domain::attribution::Attribution,

    /// Current shared source groups of an identified campaign, if provenance was recorded at
    /// creation; group membership is identity, so a pseudonymous campaign never loads them.
    pub groups: Vec<Resource>,
    /// Campaign identifier.
    pub id: i64,
    /// Display name.
    pub name: String,
    /// Lifecycle; finishing SMTP work does not complete the campaign.
    pub status: CampaignStatus,
    /// Creation timestamp.
    pub created: String,
    /// Launch timestamp.
    pub launch: String,
    /// Initial distribution end or Go zero time.
    pub send_by: String,
    /// Explicit completion timestamp or Go zero time.
    pub completed: String,
    /// Public URL template.
    pub url: String,
    /// Frozen authored resources; transport settings and credentials are not historical content.
    pub resources: Vec<Resource>,
    /// Audience and committed history, as the reporting mode may present them.
    pub audience: Audience,
    /// Effective immutable capture defaults/overrides.
    pub policy: Option<InteractionPolicy>,
}
impl Campaign {
    /// Each audience member's progress from its delivery and recorded events, the only
    /// authorities for delivery and engagement, keyed by recipient identity or by participant
    /// number. Ambiguous historical addresses remain unassigned, as in analysis.
    pub fn progress(&self, now: i64) -> std::collections::HashMap<i64, Progress> {
        let created = crate::datetime::parse_stored(&self.created)
            .ok()
            .map(|time| time.as_second());
        match &self.audience {
            Audience::Identified { recipients, events } => derive_progress(
                recipients.iter().map(|r| (r.id, r.delivery, r.due)),
                events
                    .iter()
                    .filter_map(|e| Some((e.recipient_id?, e.message.as_str(), e.time.as_str()))),
                created,
                now,
            ),
            Audience::Pseudonymous {
                participants,
                events,
            } => derive_progress(
                participants
                    .iter()
                    .map(|p| (p.participant.number, p.delivery, p.due)),
                events.iter().filter_map(|e| {
                    let participant = e.participant.as_ref()?;
                    Some((participant.number, e.message.as_str(), e.time.as_str()))
                }),
                created,
                now,
            ),
        }
    }
}
/// The single derivation of progress, from `(member, delivery, due)` and
/// `(member, message, time)` rows.
fn derive_progress<'a>(
    members: impl Iterator<Item = (i64, DeliveryState, i64)>,
    events: impl Iterator<Item = (i64, &'a str, &'a str)>,
    created: Option<i64>,
    now: i64,
) -> std::collections::HashMap<i64, Progress> {
    let mut history: std::collections::HashMap<i64, Recorded> = std::collections::HashMap::new();
    for (member, message, time) in events {
        let recorded = history.entry(member).or_default();
        recorded.evidence.record(message, false);
        if let Ok(time) = crate::datetime::parse_stored(time) {
            recorded.latest = recorded.latest.max(Some(time.as_second()));
        }
    }
    members
        .map(|(member, delivery, due)| {
            let recorded = history.remove(&member).unwrap_or_default();
            (
                member,
                Progress {
                    status: recipient_status(delivery, due, now, &recorded.evidence),
                    delivery,
                    evidence: recorded.evidence,
                    send_date: due,
                    modified_date: recipient_modified(recorded.latest, created),
                },
            )
        })
        .collect()
}
/// Summary counts derived from the same evidence as each recipient's progress.
pub fn progression(progress: &std::collections::HashMap<i64, Progress>) -> [i64; 5] {
    let mut summary = ruphish_domain::reporting::Progression::default();
    for recipient in progress.values() {
        summary.include(recipient.evidence, 1);
    }
    summary.counts
}
/// What one audience member's events record.
#[derive(Default)]
struct Recorded {
    evidence: ruphish_domain::reporting::Observations,
    latest: Option<i64>,
}
/// One current queue owner, invalidated by generation change or cancellation.
pub struct Claim {
    /// Persistent result ID, never the opaque external RID.
    pub result_id: i64,
    /// Campaign being executed.
    pub campaign_id: i64,
    /// Unique generation for conditional writes.
    pub generation: i64,
    /// Content and transport revisions used for composition; live transport is rechecked before submission.
    pub revisions: [String; 2],
    /// Fully resolved coherent message input.
    pub message: MessageInput,
}
/// Bounded delivery rows with operational counts, independent of legacy engagement.
pub struct DeliveryView {
    /// Selection-bound continuation for explicit sorted queries.
    pub next_cursor: Option<String>,
    /// Cursor for another page only when additional rows exist.
    pub next_after: Option<i64>,
    /// Compact campaign metadata; does not load bodies or legacy result arrays.
    pub campaign: CampaignHeader,
    /// State/count pairs over the whole campaign.
    pub counts: Vec<(DeliveryState, i64)>,
    /// Requested bounded page in result-ID order.
    pub items: Vec<DeliveryItem>,
}
/// Bounded campaign metadata with an evidence-based continuation cursor.
pub struct CampaignOverview {
    /// Requested page in campaign-ID order.
    pub items: Vec<CampaignHeader>,
    /// Last returned ID, only when another row exists.
    pub next_after: Option<i64>,
}
/// Metadata for campaign navigation, separate from the full legacy representation.
pub struct CampaignHeader {
    /// Server-assigned creator and last-editor attribution.
    pub attribution: ruphish_domain::attribution::Attribution,

    /// Bound domain resource, absent for an unsupported legacy origin.
    pub domain_id: Option<i64>,
    /// Current delivery eligibility failure; absent when evidence is current.
    pub domain_block: Option<String>,
    /// Persistent identifier.
    pub id: i64,
    /// Display name.
    pub name: String,
    /// How this campaign's reporting refers to its participants.
    pub reporting: Mode,
    /// Lifecycle state.
    pub status: CampaignStatus,
    /// Initial launch timestamp.
    pub launch: String,
    /// Initial distribution end, or Go zero time when unset.
    pub send_by: String,
    /// Configured public campaign URL.
    pub url: String,
    /// Referenced email template, without content or attachments.
    pub template: CampaignResource,
    /// Referenced landing page, without authored content.
    pub page: CampaignResource,
    /// Referenced sending profile, without connection credentials.
    pub profile: CampaignResource,
    /// Current subject expression, before recipient-specific rendering.
    pub subject: Option<String>,
    /// Configured profile sender, including any display name.
    pub profile_sender: Option<String>,
    /// Optional current template sender override; not a rendered per-recipient address.
    pub template_sender: Option<String>,
    /// Recipient count including migrated historical results.
    pub total: i64,
    /// Effective event-only tracking and redirect policy.
    pub policy: Option<InteractionPolicy>,
}
/// Resource identity preserves missing references without exposing another owner's data.
pub struct CampaignResource {
    /// Saved resource ID, including a missing legacy reference.
    pub id: i64,
    /// Current shared resource name; absent if the resource is unavailable.
    pub name: Option<String>,
}
/// One recipient's transport attempts, for operating delivery in both reporting modes. It never
/// contains engagement, which reporting presents per participant.
pub struct AttemptHistory {
    /// Persistent result ID within the authorized campaign.
    pub result_id: i64,
    /// Recipient mailbox from the saved campaign snapshot.
    pub email: String,
    /// Most recent attempts, descending by generation.
    pub attempts: Vec<Attempt>,
    /// Exclusive upper bound for an older page of attempts.
    pub next_attempt: Option<i64>,
}
/// One recipient's delivery state and committed transport history.
pub struct DeliveryItem {
    /// Total persisted attempts, independent of the bounded inline attempt list.
    pub attempt_count: i64,
    /// Internal cursor for pagination and mutation.
    pub id: i64,
    /// Reporting reference of an identified campaign's recipient. A pseudonymous campaign has
    /// none here: the delivery view must not connect an address to its participant.
    pub participant: Option<ParticipantReference>,
    /// Public recipient identifier.
    pub rid: String,
    /// Snapshot mailbox.
    pub email: String,
    /// Delivery state, separate from campaign lifecycle and engagement.
    pub state: DeliveryState,
    /// Next or last due UTC seconds.
    pub due: i64,
    /// Automatic retries consumed.
    pub retries: i64,
    /// Conditional mutation generation.
    pub generation: i64,
    /// Safe machine-readable reason.
    pub code: String,
    /// Chronological protocol attempts.
    pub attempts: Vec<Attempt>,
}
/// Transport evidence without bodies, credentials or raw peer responses.
pub struct Attempt {
    /// Conditional attempt generation.
    pub generation: i64,
    /// Started UTC seconds.
    pub started: i64,
    /// Ended UTC seconds, if known.
    pub finished: Option<i64>,
    /// Current or terminal attempt state.
    pub state: AttemptState,
    /// Last protocol phase.
    pub stage: String,
    /// Explicit peer response code.
    pub smtp_code: Option<i64>,
    /// Message-ID for mail-server reconciliation.
    pub message_id: String,
}


/// Result of a pause/resume command, distinguishing a newly-applied transition
/// from an idempotent replay and from a rejected stale/conflicting command —
/// so the HTTP layer can return 200/409 without re-deriving the reason.
pub enum SendingStateChange {
    /// The transition was applied; this is the new persisted hold.
    Applied(SendingHold),
    /// The requested state was already persisted at/after this command.
    AlreadyApplied(SendingHold),
}

/// Thin orchestration wrapper: validates the command against current campaign
/// status and the persisted hold via [`validate_sending_command`], then asks
/// the repository to persist the hold and control-history row atomically.
/// Callers (HTTP handlers) are expected to have already checked the caller's
/// campaign-modification permission before calling this.
pub async fn set_sending_state(
    repo: &dyn Repository,
    caller: Identity,
    campaign_id: i64,
    campaign_status: CampaignStatus,
    requested: SendingDesiredState,
    requested_sequence: Option<i64>,
    now: i64,
) -> Result<SendingStateChange, Error> {
    let current = repo
        .sending_hold(campaign_id)
        .await?
        .unwrap_or_else(|| SendingHold::default_for(campaign_id));

    match validate_sending_command(campaign_status, &current, requested, requested_sequence) {
        Err(message) => Err(Error::Invalid(message.into())),
        Ok(SendingHoldOutcome::Stale) => Err(Error::Changed),
        Ok(SendingHoldOutcome::AlreadyApplied) => Ok(SendingStateChange::AlreadyApplied(current)),
        Ok(SendingHoldOutcome::Apply { next_sequence }) => {
            let hold = SendingHold {
                campaign_id,
                state: requested,
                sequence: next_sequence,
            };
            repo.set_sending_hold(caller, hold.clone(), now).await?;
            Ok(SendingStateChange::Applied(hold))
        }
    }
}
/// Persistence owns atomic claims, cancellation and outcome/event writes.
#[async_trait::async_trait]
pub trait Queue: Send + Sync {
    /// Release only unarmed preparation, without consuming a retry.
    async fn release(&self, claim: &Claim, now: i64) -> Result<bool, Error>;
    /// Recover expired work and claim at most one eligible delivery.
    async fn claim(&self, now: i64) -> Result<Option<Claim>, Error>;
    /// Fence the current claim and persist submission before transmitting content.
    async fn arm(&self, claim: &Claim, now: i64) -> Result<bool, Error>;
    /// Atomically finalize only the matching generation; no SMTP retry on DB error.
    async fn finish(
        &self,
        claim: &Claim,
        outcome: Result<(), DeliveryFailure>,
        now: i64,
    ) -> Result<(), Error>;
}
/// Owner-authorized campaign transaction boundary.
#[async_trait::async_trait]
pub trait Repository: drafts::Repository + crate::event_edit::Repository + Send + Sync {
    /// Shared campaign context without recipient arrays, content or secrets.
    async fn header(&self, caller: Identity, id: i64) -> Result<CampaignHeader, Error>;
    /// Bounded metadata for the UI without content, secrets or event payloads.
    async fn overview(
        &self,
        caller: Identity,
        after: i64,
        limit: i64,
    ) -> Result<CampaignOverview, Error> {
        self.overview_filtered(caller, after, limit, None).await
    }
    /// Unified shared management list, filtered before a single page is selected.
    async fn directory(
        &self,
        caller: Identity,
        filter: directory::Filter,
        after: directory::Cursor,
        limit: i64,
    ) -> Result<directory::Page, Error>;
    /// Execution-only overview with an optional lifecycle filter.
    async fn overview_filtered(
        &self,
        caller: Identity,
        after: i64,
        limit: i64,
        completed: Option<bool>,
    ) -> Result<CampaignOverview, Error>;
    /// Resolve a named-zone local time using iCalendar-compatible rules:
    /// first occurrence in a fold, forward by the transition duration in a gap.
    fn resolve_time(&self, local: &str, zone: &str) -> Result<i64, Error> {
        crate::datetime::resolve_local(local, zone)
            .map(|date| date.as_second())
            .map_err(|error| Error::Invalid(error.to_string()))
    }
    /// Resolve resources and schedule without side effects.
    async fn prepare(&self, caller: Identity, input: &Create, now: i64) -> Result<Prepared, Error>;
    /// Commit the complete campaign or replay its existing idempotent launch.
    async fn create(
        &self,
        caller: Identity,
        input: Create,
        now: i64,
    ) -> Result<crate::attribution::Saved<Campaign>, Error>;
    /// Read current campaign state within ownership.
    async fn get(&self, caller: Identity, id: i64) -> Result<Campaign, Error>;
    /// List shared campaigns in stable order.
    async fn list(&self, caller: Identity) -> Result<Vec<Campaign>, Error>;
    /// Stop future execution and preserve history and first completion time.
    async fn complete(&self, caller: Identity, id: i64, now: i64) -> Result<(), Error>;
    /// Remove campaign history and fence in-flight writers in the same transaction.
    async fn delete(&self, caller: Identity, id: i64) -> Result<(), Error>;
    /// Read bounded delivery history after current authorization and ownership checks.
    async fn deliveries(
        &self,
        caller: Identity,
        id: i64,
        after: i64,
        limit: i64,
    ) -> Result<DeliveryView, Error> {
        self.deliveries_sorted(caller, id, after, limit, None).await
    }
    /// Read a globally sorted delivery page without changing legacy ID cursors.
    async fn deliveries_sorted(
        &self,
        caller: Identity,
        id: i64,
        after: i64,
        limit: i64,
        sorting: Option<
            ruphish_domain::pagination::SortedPage<ruphish_domain::pagination::DeliverySort>,
        >,
    ) -> Result<DeliveryView, Error>;
    /// Read one recipient's transport attempts after authorization, bounded to 100 items.
    async fn delivery_attempts(
        &self,
        caller: Identity,
        campaign: i64,
        result: i64,
        before: Option<i64>,
    ) -> Result<AttemptHistory, Error>;
    /// Retry known failure, or explicitly reconcile uncertainty, using current generation.
    async fn resolve(
        &self,
        caller: Identity,
        campaign: i64,
        result: i64,
        generation: i64,
        action: &str,
        now: i64,
    ) -> Result<(), Error>;
}

/// Campaign persistence capabilities supplied together by a database provider.
pub trait Store: Repository + Queue {}
impl<T: Repository + Queue> Store for T {}

/// Repository addition: merge these two methods into the existing `Repository`
/// trait (alongside `create_draft`, `save_draft`, etc. in `drafts.rs`'s trait,
/// or this crate's own campaign Repository trait, whichever owns persistence).
#[async_trait::async_trait]
pub trait SendingHoldRepository: Send + Sync {
    /// Current persisted hold, or `None` for a campaign with no row yet
    /// (pre-#118 campaigns, or one never paused) — callers treat `None` as
    /// [`SendingHold::default_for`], i.e. resumed.
    async fn sending_hold(&self, campaign_id: i64) -> Result<Option<SendingHold>, Error>;

    /// Upsert the hold and append one control-history row atomically. The
    /// implementation must write both in a single transaction: this is the
    /// "Persist one campaign-owned sending hold ... atomically" requirement
    /// from #118, and the history insert relies on the same uniqueness
    /// guarantee as the (campaign_id, sequence) index to stay idempotent
    /// under a retried logical command.
    async fn set_sending_hold(&self, caller: Identity, hold: SendingHold, now: i64)
        -> Result<(), Error>;
}