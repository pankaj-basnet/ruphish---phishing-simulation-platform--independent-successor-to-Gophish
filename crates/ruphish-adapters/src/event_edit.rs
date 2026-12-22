//! One participant-event algorithm shared by the three SQL providers.
//!
//! Reads and writes address events by campaign and participant. They never touch the recipient
//! association, so both reporting modes share them.
use ruphish_domain::events::edit::Fact;
use ruphish_domain::events::edit::Presence;

pub(crate) fn fact(time: String, message: String, details: &str) -> Fact {
    let safe: serde_json::Value =
        serde_json::from_str(&crate::participant_privacy::details(details)).unwrap_or_default();
    Fact {
        time,
        kind: ruphish_domain::events::RecordedKind::from_label(message),
        presence: Presence {
            username_present: safe["username_present"].as_bool(),
            password_present: safe["password_present"].as_bool(),
        },
    }
}
/// Closed metadata for an operator-recorded fact.
pub(crate) fn metadata(fact: &Fact) -> ruphish_domain::events::Metadata {
    ruphish_domain::events::Metadata {
        username_present: fact.presence.username_present,
        password_present: fact.presence.password_present,
        ..Default::default()
    }
}
macro_rules! repository {
    ($connection:ty, $postgres:expr) => {
        use ruphish_application::{
            auth::Identity,
            event_edit::*,
            reporting::{CampaignId, Mode, Participant, ParticipantId, ParticipantReference},
            resources::Error,
        };
        use ruphish_domain::events::RecordedKind;
        use sqlx::Row;
        macro_rules! query {
            ($sql:expr) => {
                sqlx::query(sqlx::AssertSqlSafe(crate::sql::placeholders($sql, $postgres)))
            };
        }
        /// Reads of the campaign's history return at most this many events.
        const PAGE: usize = 100;

        /// One participant's authorized campaign context.
        struct Scope {
            start: Option<ruphish_application::datetime::Timestamp>,
            end: Option<ruphish_application::datetime::Timestamp>,
            participant: Participant,
            mode: Mode,
        }
        async fn authorize(
            c: &mut $connection,
            caller: Identity,
            campaign: i64,
            reference: &ParticipantReference,
            write: bool,
        ) -> Result<Scope, Error> {
            super::resources::authorize(c, caller, write).await?;
            let row = query!("SELECT c.launch_date,c.created_date,c.completed_date,p.id AS participant_id,(SELECT reporting_mode FROM ruphish_campaign_policy WHERE campaign_id=c.id) AS reporting_mode FROM campaigns c JOIN ruphish_participants p ON p.campaign_id=c.id WHERE c.id=? AND p.reference=?")
                .bind(campaign).bind(reference.as_str()).fetch_optional(&mut *c).await.map_err(storage)?
                .ok_or(Error::NotFound("Participant"))?;
            let parse = |column| -> Option<ruphish_application::datetime::Timestamp> {
                row.try_get::<Option<String>, _>(column)
                    .ok()
                    .flatten()
                    .and_then(|v| ruphish_application::datetime::parse_stored(&v).ok())
                    .filter(|v| *v != ruphish_application::datetime::ZERO_TIMESTAMP)
            };
            Ok(Scope {
                start: parse("launch_date").or_else(|| parse("created_date")),
                end: parse("completed_date"),
                participant: Participant::resolved(
                    CampaignId::new(campaign),
                    ParticipantId::new(row.try_get("participant_id").map_err(storage)?),
                ),
                mode: crate::reporting::mode(row.try_get("reporting_mode").map_err(storage)?)?,
            })
        }
        /// The participant's events with IDs below `before`, newest first.
        async fn rows(
            c: &mut $connection,
            scope: &Scope,
            before: i64,
            limit: usize,
        ) -> Result<Vec<Recorded>, Error> {
            let rows = query!(format!(
                "SELECT e.id,e.time,{} AS message,e.metadata AS details,e.source,e.revision,e.edited,e.client FROM events e WHERE e.campaign_id=? AND e.participant_id=? AND e.id<? ORDER BY e.id DESC LIMIT {limit}",
                crate::reporting::event_message()
            ))
            .bind(scope.participant.campaign().get())
            .bind(scope.participant.id().get())
            .bind(before)
            .fetch_all(c)
            .await
            .map_err(storage)?;
            rows.iter()
                .map(|row| {
                    let text = |column| -> Result<String, Error> {
                        Ok(row
                            .try_get::<Option<String>, _>(column)
                            .map_err(storage)?
                            .unwrap_or_default())
                    };
                    let details = text("details")?;
                    Ok(Recorded {
                        record: Record {
                            // Pseudonymous reporting excludes client metadata.
                            client: match scope.mode {
                                Mode::Identified => crate::participant_privacy::client(
                                    row.try_get::<Option<String>, _>("client")
                                        .map_err(storage)?
                                        .as_deref(),
                                )?,
                                Mode::Pseudonymous => None,
                            },
                            id: row.try_get("id").map_err(storage)?,
                            source: text("source")?,
                            revision: row.try_get("revision").map_err(storage)?,
                            edited: row.try_get::<bool, _>("edited").map_err(storage)?,
                            current: crate::event_edit::fact(text("time")?, text("message")?, &details),
                        },
                        details: crate::participant_privacy::details(&details),
                    })
                })
                .collect()
        }
        async fn load(c: &mut $connection, scope: &Scope, id: i64) -> Result<Record, Error> {
            let before = id.checked_add(1).ok_or(Error::NotFound("Event"))?;
            rows(c, scope, before, 1)
                .await?
                .pop()
                .map(|event| event.record)
                .filter(|record| record.id == id)
                .ok_or(Error::NotFound("Event"))
        }
        #[async_trait::async_trait]
        impl Repository for super::campaigns::Campaigns {
            async fn participant_events(
                &self, caller: Identity, campaign: i64, participant: &ParticipantReference, before: Option<i64>,
            ) -> Result<History, Error> {
                let mut tx = snapshot(&self.pool).await?;
                let scope = authorize(&mut tx, caller, campaign, participant, false).await?;
                let mut events = rows(&mut tx, &scope, before.unwrap_or(i64::MAX), PAGE + 1).await?;
                commit(tx).await?;
                let more = events.len() > PAGE;
                events.truncate(PAGE);
                Ok(History {
                    next_event: events.last().map(|e| e.record.id).filter(|_| more),
                    events,
                })
            }
            async fn change_event(
                &self, caller: Identity, campaign: i64, participant: &ParticipantReference, change: Change, now: i64,
            ) -> Result<Outcome, Error> {
                let mut tx = begin(&self.pool).await?;
                let scope = authorize(&mut tx, caller, campaign, participant, true).await?;
                let participant = scope.participant;
                let value = validate(&change, scope.start, scope.end, now).map_err(|e| Error::Invalid(e.into()))?;
                if change.action == Action::Add {
                    let fact = value.ok_or(Error::Internal)?;
                    if let Some(id) = query!("SELECT id FROM events WHERE campaign_id=? AND participant_id=? AND create_key=?")
                        .bind(campaign).bind(participant.id().get()).bind(&change.request_id).fetch_optional(&mut *tx).await.map_err(storage)? {
                        let record = load(&mut tx, &scope, id.try_get("id").map_err(storage)?).await?;
                        if record.revision != 0 || !record.current.same_values(&fact) { return Err(Error::Changed); }
                        return Ok(Outcome { id: record.id, event: Some(record) });
                    }
                    let RecordedKind::Known(kind) = &fact.kind else { return Err(Error::Internal); };
                    let id = super::events::record(&mut tx, &crate::database::events::NewEvent {
                        subject: crate::database::events::Subject::Participant(participant),
                        time: &fact.time,
                        kind: *kind,
                        metadata: crate::event_edit::metadata(&fact),
                        source: ruphish_domain::reporting::Source::Operator,
                        client: None,
                        create_key: Some(&change.request_id),
                    }).await.map_err(storage)?;
                    let record = Record { client: None, id, source: "operator".into(), revision: 0, edited: false, current: fact };
                    commit(tx).await?;
                    return Ok(Outcome { id, event: Some(record) });
                }
                let id = change.event_id.ok_or(Error::Internal)?;
                let mut record = load(&mut tx, &scope, id).await?;
                if !record.editable() { return Err(Error::Invalid("This event is read-only".into())); }
                if record.revision != change.revision {
                    // An acknowledgement may have been lost; matching the requested next
                    // version is safe to acknowledge without writing anything again.
                    if change.action == Action::Edit && change.revision.checked_add(1) == Some(record.revision)
                        && value.as_ref().is_some_and(|v| record.current.same_values(v)) {
                        return Ok(Outcome { id, event: Some(record) });
                    }
                    return Err(Error::Changed);
                }
                if change.action == Action::Delete {
                    query!("DELETE FROM ruphish_webhook_attempts WHERE job_id IN (SELECT id FROM ruphish_webhook_jobs WHERE event_id=?)")
                        .bind(id).execute(&mut *tx).await.map_err(storage)?;
                    query!("DELETE FROM ruphish_webhook_jobs WHERE event_id=?")
                        .bind(id).execute(&mut *tx).await.map_err(storage)?;
                    query!("DELETE FROM ruphish_participant_receipts WHERE event_id=?")
                        .bind(id).execute(&mut *tx).await.map_err(storage)?;
                    query!("DELETE FROM events WHERE id=? AND campaign_id=? AND participant_id=?")
                        .bind(id).bind(campaign).bind(participant.id().get()).execute(&mut *tx).await.map_err(storage)?;
                    commit(tx).await?;
                    return Ok(Outcome { id, event: None });
                }
                let fact = value.ok_or(Error::Internal)?;
                if record.current.same_values(&fact) { return Ok(Outcome { id, event: Some(record) }); }
                let revision = record.revision.checked_add(1).ok_or(Error::Internal)?;
                let RecordedKind::Known(kind) = fact.kind else { return Err(Error::Internal); };
                let metadata = crate::participant_privacy::encode(&crate::event_edit::metadata(&fact))
                    .map_err(|_| Error::Internal)?;
                query!("UPDATE events SET time=?,kind=?,metadata=?,edited=TRUE,revision=? WHERE id=? AND campaign_id=? AND participant_id=?")
                    .bind(&fact.time).bind(kind.key()).bind(metadata).bind(revision).bind(id).bind(campaign).bind(participant.id().get())
                    .execute(&mut *tx).await.map_err(storage)?;
                // Do not send edited values through an as-yet-undelivered original job.
                query!("DELETE FROM ruphish_webhook_attempts WHERE job_id IN (SELECT id FROM ruphish_webhook_jobs WHERE event_id=?)")
                    .bind(id).execute(&mut *tx).await.map_err(storage)?;
                query!("DELETE FROM ruphish_webhook_jobs WHERE event_id=?")
                    .bind(id).execute(&mut *tx).await.map_err(storage)?;
                record.current = fact;
                record.revision = revision;
                record.edited = true;
                commit(tx).await?;
                Ok(Outcome { id, event: Some(record) })
            }
        }
    };
}
pub(crate) use repository;
