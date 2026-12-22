//! Event semantics shared by reporting, ingestion and integrations.

/// Evidence for one uniquely identified campaign recipient within a selected scope.
/// Repeated and out-of-order observations only set flags; they never create events.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Observations {
    /// Recorded SMTP acceptance.
    pub accepted: bool,
    /// Recorded image fetch.
    pub opened: bool,
    /// Recorded landing-page visit.
    pub clicked: bool,
    /// Recorded form submission, with or without password presence.
    pub submitted: bool,
    /// Recorded report, independent of interaction progression.
    pub reported: bool,
    /// Explicit positive password presence on a submission.
    pub credentials: bool,
}

impl Observations {
    /// Merge a recorded event. Unknown kinds cannot affect counts.
    pub fn record(&mut self, kind: &str, password_present: bool) {
        match kind {
            "Email Sent" => self.accepted = true,
            "Email Opened" => self.opened = true,
            "Clicked Link" => self.clicked = true,
            "Submitted Data" => {
                self.submitted = true;
                self.credentials |= password_present;
            }
            "Email Reported" => self.reported = true,
            _ => {}
        }
    }
}

/// Distinct-recipient progression counts, not raw event totals.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Progression {
    /// Accepted, opened (including clicks/submissions), clicked (including
    /// submissions), submitted and reported. Acceptance is never inferred.
    pub counts: [i64; 5],
    /// Submitting alone does not imply positive password presence.
    pub credentials_entered: i64,
}

impl Progression {
    /// Add a group of recipients with identical evidence. Adapters may group
    /// flags in SQL to keep aggregation memory independent of audience size.
    /// This is the single owner of progression inference for all summaries.
    pub fn include(&mut self, evidence: Observations, recipients: i64) {
        let clicked = evidence.clicked || evidence.submitted;
        let flags = [
            evidence.accepted,
            evidence.opened || clicked,
            clicked,
            evidence.submitted,
            evidence.reported,
        ];
        for (count, present) in self.counts.iter_mut().zip(flags) {
            *count += i64::from(present) * recipients;
        }
        self.credentials_entered +=
            i64::from(evidence.submitted && evidence.credentials) * recipients;
    }
}

/// Validate an inclusive start/exclusive end window and bounded query size.
pub fn valid_window(from: Option<i64>, until: Option<i64>, limit: usize) -> bool {
    (1..=200).contains(&limit) && !matches!((from, until), (Some(a), Some(b)) if a >= b)
}

/// Stable recipient columns accepted by analysis and export APIs. Identity columns belong to
/// one reporting mode: `Email` and `Name` to identified campaigns, `Participant` to
/// pseudonymous campaigns.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecipientSort {
    /// Audience email address.
    Email,
    /// Audience display name.
    Name,
    /// Participant number in allocation order.
    Participant,
    /// Current delivery state.
    Delivery,
    /// Recorded SMTP acceptances.
    Accepted,
    /// Recorded opens.
    Opened,
    /// Recorded visits.
    Clicked,
    /// Recorded submissions.
    Submitted,
    /// Recorded reports, excluding undated historical flags.
    Reported,
}
impl RecipientSort {
    /// Whether this column exists in reports of `mode`.
    pub const fn available(self, mode: Mode) -> bool {
        match self {
            Self::Email | Self::Name => matches!(mode, Mode::Identified),
            Self::Participant => matches!(mode, Mode::Pseudonymous),
            _ => true,
        }
    }
    /// The identity column a report of `mode` is ordered by when no column is requested.
    pub const fn default_for(mode: Mode) -> Self {
        match mode {
            Mode::Identified => Self::Email,
            Mode::Pseudonymous => Self::Participant,
        }
    }
}

/// Explicit ordering direction, shared by browser tables and API queries.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    /// Lowest values first.
    #[default]
    Asc,
    /// Highest values first.
    Desc,
}

/// Event-table ordering, independent of the recipient-table selection.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum EventSort {
    /// Observation instant.
    #[default]
    Time,
    /// Recorded event kind.
    Kind,
    /// Observation provenance.
    Source,
    /// Optional credential-presence flag, never participant values.
    PasswordPresent,
}

/// How a campaign's reporting refers to its participants, fixed when the audience is created.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Reporting may resolve a participant to the recipient it was allocated for.
    #[default]
    Identified,
    /// Reporting refers to participants only by their campaign-scoped reference.
    Pseudonymous,
}
impl Mode {
    /// Decode the stored identifier; invalid state is not silently defaulted.
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "identified" => Some(Self::Identified),
            "pseudonymous" => Some(Self::Pseudonymous),
            _ => None,
        }
    }
    /// Stable storage identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Identified => "identified",
            Self::Pseudonymous => "pseudonymous",
        }
    }
}

/// Distinct stored identities that reporting keeps apart, so the compiler rejects passing one
/// where another is expected. Each wraps the storage key it was read from.
macro_rules! identity {
    ($($(#[$doc:meta])* $name:ident;)*) => {$(
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(i64);
        impl $name {
            /// Wrap a stored key of this identity.
            pub const fn new(value: i64) -> Self {
                Self(value)
            }
            /// The stored key, for binding.
            pub const fn get(self) -> i64 {
                self.0
            }
        }
    )*};
}
identity! {
    /// A campaign.
    CampaignId;
    /// A campaign recipient: the audience row that delivery and identified results address.
    RecipientId;
    /// A reporting participant, the only identity recipient events are stored with. A recipient
    /// identity is never accepted in its place:
    ///
    /// ```compile_fail
    /// use ruphish_domain::reporting::{ParticipantId, RecipientId};
    /// fn record(_: ParticipantId) {}
    /// record(RecipientId::new(1));
    /// ```
    ParticipantId;
}

/// Unpredictable, campaign-scoped participant identity: 32 lowercase hexadecimal characters.
/// It is generated once and stored, never derived from recipient data or other tokens.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ParticipantReference(String);
impl ParticipantReference {
    /// Encode freshly generated random bytes.
    pub fn from_random(bytes: [u8; 16]) -> Self {
        use std::fmt::Write;
        let mut value = String::with_capacity(32);
        for byte in bytes {
            // Writing to a String cannot fail.
            let _ = write!(value, "{byte:02x}");
        }
        Self(value)
    }
    /// Accept only the canonical stored form.
    pub fn parse(value: &str) -> Option<Self> {
        (value.len() == 32
            && value
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .then(|| Self(value.to_owned()))
    }
    /// Canonical stored form.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// How pseudonymous reporting presents a participant: its stored reference and its position in
/// the campaign's allocation order. Allocation is shuffled, so the number reveals nothing about
/// the audience order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pseudonym {
    /// Campaign-scoped random reference.
    pub reference: ParticipantReference,
    /// One-based position in allocation order, stable for the campaign.
    pub number: i64,
}
impl Pseudonym {
    /// Display label in address form on a reserved, non-deliverable domain, so a copied label
    /// can never reach a mailbox. It is presentation only, never an address field.
    pub fn label(&self) -> String {
        format!("participant-{}@pseudonymous.invalid", self.number)
    }
}

/// Recorded observation provenance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Source {
    /// Explicit operator addition, never a participant webhook.
    #[serde(rename = "operator")]
    Operator,
    /// Imported event history.
    #[serde(rename = "legacy")]
    Legacy,
    /// Application-generated observation.
    #[serde(rename = "application")]
    Application,
    /// Public tracking endpoint.
    #[serde(rename = "public")]
    Public,
    /// Verified reporting mailbox.
    #[serde(rename = "mailbox")]
    Mailbox,
}
impl Source {
    /// Decode the stored identifier; invalid state is not silently defaulted.
    pub fn from_stored(value: &str) -> Option<Self> {
        match value {
            "operator" => Some(Self::Operator),
            "legacy" => Some(Self::Legacy),
            "application" => Some(Self::Application),
            "public" => Some(Self::Public),
            "mailbox" => Some(Self::Mailbox),
            _ => None,
        }
    }
    /// Stable value used by storage, presentation and tabular exports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Operator => "operator",
            Self::Legacy => "legacy",
            Self::Application => "application",
            Self::Public => "public",
            Self::Mailbox => "mailbox",
        }
    }
}
