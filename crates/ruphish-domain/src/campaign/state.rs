//! Canonical campaign lifecycle and transport identities.
/// Recorded campaign lifecycle, including supported imported lifecycle states.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum CampaignStatus {
    /// Created but not launched.
    #[serde(rename = "Created")]
    Created,
    /// Waiting for launch.
    #[serde(rename = "Queued")]
    Queued,
    /// Active execution.
    #[serde(rename = "In progress")]
    InProgress,
    /// Imported execution whose messages have been sent.
    #[serde(rename = "Emails Sent")]
    EmailsSent,
    /// Closed execution.
    #[serde(rename = "Completed")]
    Completed,
}
impl CampaignStatus {
    /// Decode the stored identifier; invalid state is not silently defaulted.
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "Created" => Some(Self::Created),
            "Queued" => Some(Self::Queued),
            "In progress" => Some(Self::InProgress),
            "Emails Sent" => Some(Self::EmailsSent),
            "Completed" => Some(Self::Completed),
            _ => None,
        }
    }
    /// Stable value used by storage, presentation and tabular exports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Created => "Created",
            Self::Queued => "Queued",
            Self::InProgress => "In progress",
            Self::EmailsSent => "Emails Sent",
            Self::Completed => "Completed",
        }
    }
    /// Completion is terminal: a sending hold cannot keep a completed campaign paused.
    pub fn can_hold_sending(self) -> bool {
        !matches!(self, Self::Completed)
    }
}

/// Transport state reported independently from recipient engagement.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
pub enum DeliveryState {
    /// Waiting for a delivery attempt.
    #[serde(rename = "ready")]
    Ready,
    /// Preparing a message.
    #[serde(rename = "preparing")]
    Preparing,
    /// SMTP submission in progress.
    #[serde(rename = "submitting")]
    Submitting,
    /// Waiting for a retry.
    #[serde(rename = "retry")]
    Retry,
    /// SMTP acceptance recorded.
    #[serde(rename = "accepted")]
    Accepted,
    /// Permanent failure.
    #[serde(rename = "failed")]
    Failed,
    /// External delivery outcome is ambiguous.
    #[serde(rename = "unknown")]
    Unknown,
    /// Operator action required.
    #[serde(rename = "blocked")]
    Blocked,
    /// Delivery cancelled.
    #[serde(rename = "cancelled")]
    Cancelled,
}
impl DeliveryState {
    /// States that need operator attention whatever the recipient's engagement: a permanent
    /// failure, an uncertain outcome, or a block.
    pub const PROBLEMS: [Self; 3] = [Self::Failed, Self::Unknown, Self::Blocked];
    /// Whether this delivery needs operator attention, as defined by [`Self::PROBLEMS`].
    pub fn is_problem(self) -> bool {
        Self::PROBLEMS.contains(&self)
    }
    /// Decode the stored identifier; invalid state is not silently defaulted.
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "ready" => Some(Self::Ready),
            "preparing" => Some(Self::Preparing),
            "submitting" => Some(Self::Submitting),
            "retry" => Some(Self::Retry),
            "accepted" => Some(Self::Accepted),
            "failed" => Some(Self::Failed),
            "unknown" => Some(Self::Unknown),
            "blocked" => Some(Self::Blocked),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
    /// Stable value used by storage, presentation and tabular exports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Preparing => "preparing",
            Self::Submitting => "submitting",
            Self::Retry => "retry",
            Self::Accepted => "accepted",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Blocked => "blocked",
            Self::Cancelled => "cancelled",
        }
    }
}

/// A protocol attempt has its own lifecycle; abandoned preparation never implies submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptState {
    /// Preparing without permission to submit.
    Preparing,
    /// Armed SMTP submission.
    Submitting,
    /// A retryable failure ended this attempt.
    Retry,
    /// SMTP acceptance recorded.
    Accepted,
    /// Permanent failure or exhausted retry budget.
    Failed,
    /// Acceptance may have occurred.
    Unknown,
    /// Configuration or policy needs operator attention.
    Blocked,
    /// Cancelled before further delivery work.
    Cancelled,
    /// Preparation lease expired without arming submission.
    Abandoned,
}
impl AttemptState {
    /// Stable protocol-history label for presentation and storage assertions.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Preparing => "preparing",
            Self::Submitting => "submitting",
            Self::Retry => "retry",
            Self::Accepted => "accepted",
            Self::Failed => "failed",
            Self::Unknown => "unknown",
            Self::Blocked => "blocked",
            Self::Cancelled => "cancelled",
            Self::Abandoned => "abandoned",
        }
    }
    /// Decode stored history without treating queue-only states as attempts.
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "preparing" => Some(Self::Preparing),
            "submitting" => Some(Self::Submitting),
            "retry" => Some(Self::Retry),
            "accepted" => Some(Self::Accepted),
            "failed" => Some(Self::Failed),
            "unknown" => Some(Self::Unknown),
            "blocked" => Some(Self::Blocked),
            "cancelled" => Some(Self::Cancelled),
            "abandoned" => Some(Self::Abandoned),
            _ => None,
        }
    }
}

/// The discriminator selects the lifecycle belonging to a directory entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "status", rename_all = "snake_case")]
pub enum DirectoryState {
    /// Saved draft state, separate from execution.
    Draft(crate::campaign::draft::Status),
    /// Launched campaign lifecycle.
    Campaign(CampaignStatus),
}

/// Desired-state command for the campaign-owned sending hold. Explicit
/// desired-state (not a toggle) so repeated/late commands are idempotent
/// and comparable for staleness.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendingDesiredState {
    /// No submissions should be authorized for this campaign.
    Paused,
    /// Submissions proceed under ordinary eligibility rules.
    Resumed,
}
impl SendingDesiredState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Paused => "paused",
            Self::Resumed => "resumed",
        }
    }
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "paused" => Some(Self::Paused),
            "resumed" => Some(Self::Resumed),
            _ => None,
        }
    }
}

/// One campaign-owned sending hold row. `sequence` is a monotonic command
/// counter (not a timestamp) used to reject stale/conflicting commands
/// regardless of clock skew; it increments on every accepted transition.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SendingHold {
    pub campaign_id: i64,
    pub state: SendingDesiredState,
    pub sequence: i64,
}
impl SendingHold {
    /// Campaigns created before this feature existed resume with no hold:
    /// absence of a row means "resumed", never "paused".
    pub fn default_for(campaign_id: i64) -> Self {
        Self {
            campaign_id,
            state: SendingDesiredState::Resumed,
            sequence: 0,
        }
    }
    pub fn is_paused(&self) -> bool {
        matches!(self.state, SendingDesiredState::Paused)
    }
}

/// Validate a requested transition against campaign lifecycle and the
/// currently persisted hold. Returns the next sequence number to persist,
/// or an explicit reason the command is rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendingHoldOutcome {
    /// Apply the transition; persist this sequence with the new state.
    Apply { next_sequence: i64 },
    /// Same desired state already persisted at/after this command: no-op, not an error.
    AlreadyApplied,
    /// A newer command already moved the hold past this one.
    Stale,
}
pub fn validate_sending_command(
    campaign_status: CampaignStatus,
    current: &SendingHold,
    requested: SendingDesiredState,
    requested_sequence: Option<i64>,
) -> Result<SendingHoldOutcome, &'static str> {
    if !campaign_status.can_hold_sending() {
        return Err("Completed campaigns cannot pause or resume sending");
    }
    if matches!(campaign_status, CampaignStatus::Created) {
        return Err("Drafts have no running delivery to pause");
    }
    // A stale/conflicting command is one whose caller-supplied sequence is
    // behind the persisted one (e.g. a delayed resume racing a newer pause).
    if let Some(seen) = requested_sequence
        && seen < current.sequence
    {
        return Ok(SendingHoldOutcome::Stale);
    }
    if current.state == requested {
        return Ok(SendingHoldOutcome::AlreadyApplied);
    }
    Ok(SendingHoldOutcome::Apply {
        next_sequence: current.sequence + 1,
    })
}