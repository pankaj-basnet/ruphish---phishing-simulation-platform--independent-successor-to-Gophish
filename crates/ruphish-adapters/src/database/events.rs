//! The one event record every provider writer persists.
//!
//! Providers own only binding and identity retrieval; the kind, metadata and provenance of
//! each application-recorded event, the stored columns, metadata encoding, subject
//! validation, publication rule and outbox statements are defined here once. No provider
//! uses database triggers for the outbox.
use ruphish_application::{
    interactions::Action,
    reporting::{CampaignId, Participant},
};
use ruphish_domain::{
    events::{DeliveryCode, Kind, Metadata, client_info::Info},
    reporting::Source,
};

/// Whom an event is about: its campaign as a whole, or one resolved participant.
#[derive(Clone, Copy)]
pub(crate) enum Subject {
    /// A campaign-wide event; the write fails if the campaign does not exist.
    Campaign(CampaignId),
    /// A recipient event, stored with the participant alone; identity is resolved through the
    /// participant link when read.
    Participant(Participant),
}

/// A new observation.
pub(crate) struct NewEvent<'a> {
    /// Owning campaign or participant.
    pub(crate) subject: Subject,
    /// Stored UTC timestamp text.
    pub(crate) time: &'a str,
    /// Canonical observation kind.
    pub(crate) kind: Kind,
    /// Closed metadata; empty metadata is stored as an empty string.
    pub(crate) metadata: Metadata,
    /// Provenance; operator additions are never published to webhooks.
    pub(crate) source: Source,
    /// Coarse request categories for participant requests.
    pub(crate) client: Option<Info>,
    /// Operator request identity for idempotent additions.
    pub(crate) create_key: Option<&'a str>,
}

/// Encoded bind values in statement order.
pub(crate) struct Values<'a> {
    pub(crate) time: &'a str,
    pub(crate) kind: &'static str,
    pub(crate) metadata: String,
    pub(crate) source: &'static str,
    pub(crate) client: Option<String>,
    pub(crate) create_key: Option<&'a str>,
    /// Bound only for participant events, before the campaign.
    pub(crate) participant: Option<i64>,
    pub(crate) campaign: i64,
}

/// Participant events require the participant to belong to the event's campaign.
const PARTICIPANT: &str = "INSERT INTO events(campaign_id,time,kind,metadata,participant_id,source,client,create_key) SELECT p.campaign_id,?,?,?,p.id,?,?,? FROM ruphish_participants p WHERE p.id=? AND p.campaign_id=?";
const CAMPAIGN: &str = "INSERT INTO events(campaign_id,time,kind,metadata,source,client,create_key) SELECT c.id,?,?,?,?,?,? FROM campaigns c WHERE c.id=?";
/// One job per active webhook, while the feature is enabled, for one published event.
const OUTBOX: &str = "INSERT INTO ruphish_webhook_jobs(webhook_id,revision,event_id) SELECT w.id,s.revision,? FROM webhooks w JOIN ruphish_webhook_state s ON s.webhook_id=w.id WHERE w.is_active AND (SELECT webhooks_enabled FROM ruphish_settings WHERE id=1)";
/// A campaign's events with everything that belongs to them, children first.
const CAMPAIGN_REMOVAL: [&str; 4] = [
    "DELETE FROM ruphish_webhook_attempts WHERE job_id IN (SELECT j.id FROM ruphish_webhook_jobs j JOIN events e ON e.id=j.event_id WHERE e.campaign_id=?)",
    "DELETE FROM ruphish_webhook_jobs WHERE event_id IN (SELECT id FROM events WHERE campaign_id=?)",
    "DELETE FROM ruphish_legacy_event_attributions WHERE event_id IN (SELECT id FROM events WHERE campaign_id=?)",
    "DELETE FROM events WHERE campaign_id=?",
];

/// Enqueue statement binding one event identity.
pub(crate) fn outbox(postgres: bool) -> String {
    crate::sql::placeholders(OUTBOX, postgres)
}

/// Campaign event removal statements, each binding the campaign identity.
pub(crate) fn campaign_removal(postgres: bool) -> [String; 4] {
    CAMPAIGN_REMOVAL.map(|sql| crate::sql::placeholders(sql, postgres))
}

impl<'a> NewEvent<'a> {
    /// An application-recorded event with no request identity.
    fn application(subject: Subject, time: &'a str, kind: Kind, metadata: Metadata) -> Self {
        Self {
            subject,
            time,
            kind,
            metadata,
            source: Source::Application,
            client: None,
            create_key: None,
        }
    }

    /// The creation of a campaign.
    pub(crate) fn campaign_created(campaign: CampaignId, time: &'a str) -> Self {
        Self::application(
            Subject::Campaign(campaign),
            time,
            Kind::CampaignCreated,
            Metadata::default(),
        )
    }

    /// A submission outcome: acceptance, or a failure with its classified reason.
    pub(crate) fn delivery(subject: Subject, time: &'a str, failure_code: Option<&str>) -> Self {
        let kind = match failure_code {
            None => Kind::EmailSent,
            Some(_) => Kind::EmailError,
        };
        let metadata = Metadata {
            code: failure_code.and_then(crate::participant_privacy::delivery_code),
            ..Metadata::default()
        };
        Self::application(subject, time, kind, metadata)
    }

    /// A submission whose outcome was lost after the durable boundary.
    pub(crate) fn outcome_unknown(subject: Subject, time: &'a str) -> Self {
        let metadata = Metadata {
            code: Some(DeliveryCode::DeliveryOutcomeUnknown),
            ..Metadata::default()
        };
        Self::application(subject, time, Kind::EmailError, metadata)
    }

    /// An administrator reconciliation step; none for an action outside the closed schema.
    pub(crate) fn reconciliation(
        subject: Subject,
        time: &'a str,
        kind: Kind,
        action: &str,
        actor: i64,
    ) -> Option<Self> {
        let metadata = Metadata {
            action: Some(crate::participant_privacy::resolution(action)?),
            actor: Some(u64::try_from(actor).ok()?),
            ..Metadata::default()
        };
        Some(Self::application(subject, time, kind, metadata))
    }

    /// A report of the campaign message received through a reporting mailbox.
    pub(crate) fn reported(subject: Subject, time: &'a str) -> Self {
        Self {
            source: Source::Mailbox,
            ..Self::application(subject, time, Kind::EmailReported, Metadata::default())
        }
    }

    /// A participant's own request; none for an action that records nothing.
    pub(crate) fn interaction(
        participant: Participant,
        time: &'a str,
        action: &Action,
    ) -> Option<Self> {
        let password_present = match action {
            Action::Submit {
                password_present, ..
            } => Some(*password_present),
            _ => None,
        };
        Some(Self {
            subject: Subject::Participant(participant),
            time,
            kind: action.kind()?,
            metadata: Metadata {
                password_present,
                ..Metadata::default()
            },
            source: Source::Public,
            client: action.client(),
            create_key: None,
        })
    }

    /// Insert statement for this subject; PostgreSQL numbers placeholders and returns the identity.
    pub(crate) fn statement(&self, postgres: bool) -> String {
        let sql = match self.subject {
            Subject::Participant(_) => PARTICIPANT,
            Subject::Campaign(_) => CAMPAIGN,
        };
        let sql = crate::sql::placeholders(sql, postgres);
        if postgres {
            format!("{sql} RETURNING id")
        } else {
            sql
        }
    }

    /// Encode the closed representation before any statement runs.
    pub(crate) fn values(&self) -> Result<Values<'a>, sqlx::Error> {
        let encode = |error: serde_json::Error| sqlx::Error::Encode(Box::new(error));
        Ok(Values {
            time: self.time,
            kind: self.kind.key(),
            metadata: crate::participant_privacy::encode(&self.metadata).map_err(encode)?,
            source: self.source.as_str(),
            client: self
                .client
                .map(|client| serde_json::to_string(&client))
                .transpose()
                .map_err(encode)?,
            create_key: self.create_key,
            participant: match self.subject {
                Subject::Participant(participant) => Some(participant.id().get()),
                Subject::Campaign(_) => None,
            },
            campaign: match self.subject {
                Subject::Participant(participant) => participant.campaign().get(),
                Subject::Campaign(campaign) => campaign.get(),
            },
        })
    }

    /// Whether the event enters the webhook outbox.
    pub(crate) fn published(&self) -> bool {
        self.source != Source::Operator
    }
}
