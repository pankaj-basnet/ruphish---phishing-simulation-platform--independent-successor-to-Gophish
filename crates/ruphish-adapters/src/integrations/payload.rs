//! Participant-event webhook bodies, typed by the campaign's reporting mode.
//!
//! A body is built from stored state for every attempt, so queued jobs and retries follow the
//! campaign's mode without a second copy of any identity.
use ruphish_application::resources::Error;
use ruphish_domain::events::client_info::Info;
use serde::Serialize;

/// Why a job cannot be sent when its campaign or participant state cannot be presented.
pub(crate) const UNPRESENTABLE: &str = "webhook_reporting_identity_invalid";

/// The closed body of one participant event. The pseudonymous variant has no field that could
/// carry an address or client metadata.
#[derive(Serialize)]
#[serde(tag = "reporting_mode", rename_all = "snake_case")]
pub(crate) enum Body {
    /// Event of an identified campaign.
    Identified {
        /// Owning campaign.
        campaign_id: i64,
        /// Administrator-supplied address, empty for campaign-wide events.
        email: String,
        /// Recorded time.
        time: String,
        /// Recorded event name.
        message: String,
        /// Coarse request categories, when observed.
        client: Option<Info>,
        /// Sanitized string-encoded metadata.
        details: String,
    },
    /// Event of a pseudonymous campaign.
    Pseudonymous {
        /// Owning campaign.
        campaign_id: i64,
        /// The participant, or none for campaign-wide events.
        participant: Option<Participant>,
        /// Recorded time.
        time: String,
        /// Recorded event name.
        message: String,
        /// Sanitized string-encoded metadata.
        details: String,
    },
}
/// The same pseudonym that results present.
#[derive(Serialize)]
pub(crate) struct Participant {
    reference: String,
    number: i64,
    label: String,
}
impl From<ruphish_application::reporting::Pseudonym> for Participant {
    fn from(pseudonym: ruphish_application::reporting::Pseudonym) -> Self {
        Self {
            label: pseudonym.label(),
            number: pseudonym.number,
            reference: pseudonym.reference.as_str().to_owned(),
        }
    }
}
impl Body {
    pub(crate) fn encode(&self) -> Result<Vec<u8>, Error> {
        serde_json::to_vec(self).map_err(|_| Error::Internal)
    }
}

/// Body construction for one provider connection. The invoking module supplies `db`, the
/// classification of a read failure.
macro_rules! repository {
    ($connection:ty, $postgres:expr) => {
        /// The body of `event`; [`Error::Internal`] when stored state cannot be presented in the
        /// campaign's reporting mode.
        async fn payload(c: &mut $connection, event: i64) -> Result<Vec<u8>, Error> {
            use crate::integrations::payload::Body;
            use ruphish_application::reporting::Mode;
            macro_rules! query {
                ($sql:expr) => {
                    sqlx::query(sqlx::AssertSqlSafe(crate::sql::placeholders($sql, $postgres)))
                };
            }
            let stored = query!("SELECT p.reporting_mode FROM events e LEFT JOIN ruphish_campaign_policy p ON p.campaign_id=e.campaign_id WHERE e.id=?")
                .bind(event)
                .fetch_one(&mut *c)
                .await
                .map_err(db)?;
            let body = match crate::reporting::mode(stored.try_get("reporting_mode").map_err(db)?)? {
                Mode::Identified => {
                    let r = query!("SELECT campaign_id,email,time,message,details,client FROM event_history WHERE id=?")
                        .bind(event)
                        .fetch_one(&mut *c)
                        .await
                        .map_err(db)?;
                    Body::Identified {
                        campaign_id: r.try_get("campaign_id").map_err(db)?,
                        email: text(&r, "email")?,
                        time: text(&r, "time")?,
                        message: text(&r, "message")?,
                        client: crate::participant_privacy::client(
                            r.try_get::<Option<String>, _>("client")
                                .map_err(db)?
                                .as_deref(),
                        )?,
                        details: crate::participant_privacy::details(&text(&r, "details")?),
                    }
                }
                Mode::Pseudonymous => {
                    let r = query!(format!(
                        "SELECT e.campaign_id,e.time,{} AS message,e.metadata AS details,e.participant_id,p.reference,CASE WHEN p.id IS NULL THEN NULL ELSE (SELECT count(*) FROM ruphish_participants o WHERE o.campaign_id=p.campaign_id AND o.id<=p.id) END AS participant_number FROM events e LEFT JOIN ruphish_participants p ON p.id=e.participant_id AND p.campaign_id=e.campaign_id WHERE e.id=?",
                        crate::reporting::event_message()
                    ))
                    .bind(event)
                    .fetch_one(&mut *c)
                    .await
                    .map_err(db)?;
                    let participant = crate::reporting::pseudonym(&r, db)?;
                    if participant.is_none()
                        && r.try_get::<Option<i64>, _>("participant_id").map_err(db)?.is_some()
                    {
                        return Err(Error::Internal);
                    }
                    Body::Pseudonymous {
                        campaign_id: r.try_get("campaign_id").map_err(db)?,
                        participant: participant.map(Into::into),
                        time: text(&r, "time")?,
                        message: text(&r, "message")?,
                        details: crate::participant_privacy::details(&text(&r, "details")?),
                    }
                }
            };
            body.encode()
        }
    };
}
pub(crate) use repository;
