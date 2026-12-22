//! Complete campaign, result and summary response contracts.
use crate::campaign::reads::Pseudonym;
use crate::nullable;
use crate::resources::details as resource;
use serde::{Deserialize, Serialize};

/// Campaign identity, lifecycle and preserved schedule metadata.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metadata {
    /// Server-assigned creator and last-editor attribution.
    #[serde(flatten)]
    pub attribution: crate::attribution::Attribution,

    /// Whether this campaign collects email-open observations.
    pub track_opens: bool,
    /// Execution identity.
    pub id: i64,
    /// Display name.
    pub name: String,
    /// Campaign lifecycle.
    pub status: ruphish_domain::campaign::CampaignStatus,
    /// Creation timestamp, or explicitly unknown.
    #[serde(deserialize_with = "nullable")]
    pub created_date: Option<String>,
    /// Launch timestamp, or explicitly unknown.
    #[serde(deserialize_with = "nullable")]
    pub launch_date: Option<String>,
    /// Distribution end, or no deadline.
    #[serde(deserialize_with = "nullable")]
    pub send_by_date: Option<String>,
    /// Completion timestamp, or not completed.
    #[serde(deserialize_with = "nullable")]
    pub completed_date: Option<String>,
}

/// Frozen authored resources and the immutable campaign audience.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Campaign {
    /// Shared execution metadata.
    #[serde(flatten)]
    pub metadata: Metadata,
    /// Public campaign URL.
    pub url: String,
    /// Frozen template; unavailable imported resources have explicit empty records.
    pub template: resource::Resource<resource::Template>,
    /// Frozen landing page.
    pub page: resource::Resource<resource::Page>,
    /// Frozen sender identity with current transport settings, never the stored password.
    pub smtp: resource::Resource<resource::Profile>,
    /// Audience and history, tagged with the campaign's reporting mode.
    #[serde(flatten)]
    pub audience: Audience,
}

/// A campaign's audience and history by reporting mode. The pseudonymous variant has no recipient
/// identity, public tracking identifier, client metadata or group membership.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "reporting_mode", rename_all = "snake_case")]
pub enum Audience {
    /// Recipients and events with audience identity.
    Identified {
        /// Audience snapshots; an empty audience is omitted in this projection.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        results: Vec<Recipient>,
        /// Committed history; omitted when empty and in creation acknowledgements.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        timeline: Vec<Event>,
        /// Source groups supplied only in creation acknowledgements.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        groups: Option<Vec<resource::Resource<resource::Group>>>,
    },
    /// Participants and events by pseudonym.
    Pseudonymous {
        /// Participants in allocation order.
        participants: Vec<Participant>,
        /// Committed history; omitted when empty and in creation acknowledgements.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        timeline: Vec<ParticipantEvent>,
    },
}

/// One pseudonymous participant and its projected engagement status.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Participant {
    /// The participant's pseudonym.
    pub participant: Pseudonym,
    /// Current engagement projection, distinct from delivery state.
    pub status: String,
    /// Independent reported flag.
    pub reported: bool,
    /// Scheduled send timestamp, or explicitly unknown.
    #[serde(deserialize_with = "nullable")]
    pub send_date: Option<String>,
    /// Last change, or explicitly unknown.
    #[serde(deserialize_with = "nullable")]
    pub modified_date: Option<String>,
}

/// Sanitized event history of a pseudonymous campaign.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParticipantEvent {
    /// Owning execution.
    pub campaign_id: i64,
    /// The participant, or none for campaign-wide events.
    #[serde(deserialize_with = "nullable")]
    pub participant: Option<Pseudonym>,
    /// Recorded time, or explicitly unknown.
    #[serde(deserialize_with = "nullable")]
    pub time: Option<String>,
    /// Recorded event name.
    pub message: String,
    /// Sanitized string-encoded metadata; never participant-entered values.
    pub details: String,
}

/// One audience snapshot and its projected engagement status.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Recipient {
    /// Opaque public recipient identifier.
    pub id: String,
    /// Administrator-supplied recipient attributes.
    #[serde(flatten)]
    pub recipient: resource::Recipient,
    /// Current engagement projection, distinct from delivery state.
    pub status: String,
    /// Independent reported flag.
    pub reported: bool,
    /// Scheduled send timestamp, or explicitly unknown.
    #[serde(deserialize_with = "nullable")]
    pub send_date: Option<String>,
    /// Last change, or explicitly unknown.
    #[serde(deserialize_with = "nullable")]
    pub modified_date: Option<String>,
}

/// Sanitized event history, retaining meaningful imported event names.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Event {
    /// Immutable coarse request categories; absent for historical or non-client observations.
    pub client: Option<ruphish_domain::events::client_info::Info>,
    /// Owning execution.
    pub campaign_id: i64,
    /// Administrator-supplied recipient address, empty for campaign-wide events.
    pub email: String,
    /// Recorded time, or explicitly unknown.
    #[serde(deserialize_with = "nullable")]
    pub time: Option<String>,
    /// Recorded event name.
    pub message: String,
    /// Sanitized string-encoded metadata; never participant-entered values.
    pub details: String,
}

/// Campaign-wide counts derived from the authoritative progression rules.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Counts {
    /// Audience size.
    pub total: usize,
    /// Recorded SMTP acceptances.
    pub sent: i64,
    /// Cumulative opens.
    pub opened: i64,
    /// Cumulative clicks.
    pub clicked: i64,
    /// Recorded submissions.
    pub submitted_data: i64,
    /// Independent reports.
    pub email_reported: i64,
    /// Failed recipients.
    pub error: usize,
}

/// One campaign summary without content or credential settings.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Summary {
    /// Execution metadata.
    #[serde(flatten)]
    pub metadata: Metadata,
    /// How this campaign's reporting refers to its participants.
    pub reporting_mode: ruphish_domain::reporting::Mode,
    /// Audience and progression counts.
    pub stats: Counts,
}

/// Shared campaign summaries.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Summaries {
    /// Number of returned campaigns.
    pub total: usize,
    /// Confirmed summaries, including a legitimate empty array.
    pub campaigns: Vec<Summary>,
}
