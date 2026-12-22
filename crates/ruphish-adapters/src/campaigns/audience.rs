//! A campaign's audience and history, read in its own reporting mode.
//!
//! The pseudonymous statements select participants, delivery state and stored events only.
//! Every provider runs the one `repository!` implementation with its own connection type.

/// Audience reads for one provider connection. The invoking module supplies `storage`, the
/// classification of a read failure.
macro_rules! repository {
    ($connection:ty, $postgres:expr) => {
        use super::storage;
        use ruphish_application::{
            campaign::{
                Audience, DeliveryState, Event, ParticipantEvent, ParticipantResult,
                RecipientResult,
            },
            reporting::{Mode, ParticipantReference, Pseudonym},
            resources::{Error, Recipient},
        };
        use sqlx::Row;

        macro_rules! query {
            ($sql:expr) => {
                sqlx::query(sqlx::AssertSqlSafe(crate::sql::placeholders($sql, $postgres)))
            };
        }
        macro_rules! text {
            ($row:expr, $column:expr) => {
                $row.try_get::<Option<String>, _>($column)
                    .map_err(storage)?
                    .unwrap_or_default()
            };
        }

        /// Load the audience and ordered history of `campaign` as `mode` presents them.
        pub(super) async fn load(
            c: &mut $connection,
            campaign: i64,
            mode: Mode,
        ) -> Result<Audience, Error> {
            match mode {
                Mode::Identified => identified(c, campaign).await,
                Mode::Pseudonymous => pseudonymous(c, campaign).await,
            }
        }

        async fn identified(c: &mut $connection, campaign: i64) -> Result<Audience, Error> {
            let mut recipients = Vec::new();
            for r in query!(
                "SELECT r.id,r.r_id,r.email,r.first_name,r.last_name,r.position,d.state AS delivery,d.due \
                 FROM results r LEFT JOIN ruphish_delivery d ON d.result_id=r.id \
                 WHERE r.campaign_id=? ORDER BY r.id"
            )
            .bind(campaign)
            .fetch_all(&mut *c)
            .await
            .map_err(storage)?
            {
                recipients.push(RecipientResult {
                    id: r.try_get("id").map_err(storage)?,
                    rid: text!(r, "r_id"),
                    recipient: Recipient {
                        email: text!(r, "email"),
                        first_name: text!(r, "first_name"),
                        last_name: text!(r, "last_name"),
                        position: text!(r, "position"),
                    },
                    // Every recipient has a delivery; a missing row is corrupt state, not history.
                    delivery: DeliveryState::from_stored(&text!(r, "delivery"))
                        .ok_or(Error::Internal)?,
                    due: r.try_get("due").map_err(storage)?,
                });
            }
            let mut events = Vec::new();
            for e in query!("SELECT * FROM event_history WHERE campaign_id=? ORDER BY id")
                .bind(campaign)
                .fetch_all(&mut *c)
                .await
                .map_err(storage)?
            {
                events.push(Event {
                    client: crate::participant_privacy::client(
                        e.try_get::<Option<String>, _>("client")
                            .map_err(storage)?
                            .as_deref(),
                    )?,
                    recipient_id: e.try_get("recipient_id").map_err(storage)?,
                    id: e.try_get("id").map_err(storage)?,
                    email: text!(e, "email"),
                    time: text!(e, "time"),
                    message: text!(e, "message"),
                    details: crate::participant_privacy::details(&text!(e, "details")),
                });
            }
            Ok(Audience::Identified { recipients, events })
        }

        async fn pseudonymous(c: &mut $connection, campaign: i64) -> Result<Audience, Error> {
            let mut participants = Vec::new();
            let mut names = std::collections::HashMap::new();
            for (row, number) in query!(
                "SELECT p.id,p.reference,d.state AS delivery,d.due \
                 FROM ruphish_participants p JOIN ruphish_participant_recipients l ON l.participant_id=p.id \
                 LEFT JOIN ruphish_delivery d ON d.result_id=l.result_id \
                 WHERE p.campaign_id=? ORDER BY p.id"
            )
            .bind(campaign)
            .fetch_all(&mut *c)
            .await
            .map_err(storage)?
            .iter()
            .zip(1..)
            {
                let participant = Pseudonym {
                    // A stored reference that is not canonical is corrupt state, never presented.
                    reference: ParticipantReference::parse(&text!(row, "reference"))
                        .ok_or(Error::Internal)?,
                    number,
                };
                names.insert(
                    row.try_get::<i64, _>("id").map_err(storage)?,
                    participant.clone(),
                );
                participants.push(ParticipantResult {
                    participant,
                    delivery: DeliveryState::from_stored(&text!(row, "delivery"))
                        .ok_or(Error::Internal)?,
                    due: row.try_get("due").map_err(storage)?,
                });
            }
            let mut events = Vec::new();
            for e in query!(format!(
                "SELECT e.id,e.participant_id,e.time,{} AS message,e.metadata AS details \
                 FROM events e WHERE e.campaign_id=? ORDER BY e.id",
                crate::reporting::event_message()
            ))
            .bind(campaign)
            .fetch_all(&mut *c)
            .await
            .map_err(storage)?
            {
                let participant = e
                    .try_get::<Option<i64>, _>("participant_id")
                    .map_err(storage)?
                    .map(|id| names.get(&id).cloned().ok_or(Error::Internal))
                    .transpose()?;
                events.push(ParticipantEvent {
                    participant,
                    id: e.try_get("id").map_err(storage)?,
                    time: text!(e, "time"),
                    message: text!(e, "message"),
                    details: crate::participant_privacy::details(&text!(e, "details")),
                });
            }
            Ok(Audience::Pseudonymous {
                participants,
                events,
            })
        }
    };
}
pub(crate) use repository;
