//! Campaign participants: reporting identities and their restricted recipient association.
//!
//! Reporting refers to participants by campaign-scoped references. The statements here are
//! the only ones that write, resolve or remove the association between a participant and the
//! audience row it was allocated for. Identified reads of event identity use the `event_history`
//! view; pseudonymous reads use participants and `events`, and follow the association only to the
//! delivery state.
//! Every provider runs the one `repository!` implementation with its own connection type.
use ruphish_application::resources::Error;
use ruphish_domain::reporting::{Mode, ParticipantReference, RecipientId};
use std::collections::HashSet;

/// New participant identity, inserted in allocation order.
pub(crate) const PARTICIPANT: &str =
    "INSERT INTO ruphish_participants(campaign_id,reference) VALUES(?,?)";
/// Association of the participant just inserted with its audience row.
pub(crate) const RECIPIENT: &str = "INSERT INTO ruphish_participant_recipients(participant_id,result_id) SELECT id,? FROM ruphish_participants WHERE campaign_id=? AND reference=?";
/// The participant of an audience row within one campaign, binding the result then the campaign.
pub(crate) const RESOLVE: &str = "SELECT l.participant_id FROM ruphish_participant_recipients l JOIN ruphish_participants p ON p.id=l.participant_id WHERE l.result_id=? AND p.campaign_id=?";
/// The reference of a delivery row's recipient, for a query aliasing `ruphish_delivery` as `d`.
/// Delivery is addressed, so only an identified campaign's rows may name their participant.
pub(crate) const fn delivery_reference(mode: Mode) -> &'static str {
    match mode {
        Mode::Identified => {
            "(SELECT p.reference FROM ruphish_participant_recipients l JOIN ruphish_participants p ON p.id=l.participant_id WHERE l.result_id=d.result_id)"
        }
        Mode::Pseudonymous => "NULL",
    }
}
/// Whether a participant already recorded a request, binding the participant then the request.
pub(crate) const RECEIPT_EXISTS: &str = "SELECT EXISTS(SELECT 1 FROM ruphish_participant_receipts WHERE participant_id=? AND request_id=?)";
/// A participant's recorded request, binding the participant, the request and its event.
pub(crate) const RECEIPT: &str =
    "INSERT INTO ruphish_participant_receipts(participant_id,request_id,event_id) VALUES(?,?,?)";
/// A participant's stored events, binding the participant.
pub(crate) const EVENT_COUNT: &str = "SELECT count(*) FROM events WHERE participant_id=?";
/// Associations before identities, each binding the campaign identity.
pub(crate) const CAMPAIGN_REMOVAL: [&str; 3] = [
    "DELETE FROM ruphish_participant_receipts WHERE participant_id IN (SELECT id FROM ruphish_participants WHERE campaign_id=?)",
    "DELETE FROM ruphish_participant_recipients WHERE participant_id IN (SELECT id FROM ruphish_participants WHERE campaign_id=?)",
    "DELETE FROM ruphish_participants WHERE campaign_id=?",
];

/// Audience rows in a random order, each with a fresh reference unique within the campaign.
/// The order keeps participant storage order independent of the audience order.
pub(crate) fn allocation(
    recipients: &[RecipientId],
) -> Result<Vec<(RecipientId, ParticipantReference)>, Error> {
    allocation_from(recipients, |bytes| {
        getrandom::fill(bytes).map_err(|_| Error::Internal)
    })
}

/// `allocation` drawing its order and references from `fill`.
fn allocation_from(
    recipients: &[RecipientId],
    mut fill: impl FnMut(&mut [u8]) -> Result<(), Error>,
) -> Result<Vec<(RecipientId, ParticipantReference)>, Error> {
    let mut order = recipients.to_vec();
    let mut entropy = vec![0; order.len().saturating_mul(8)];
    fill(&mut entropy)?;
    for index in (1..order.len()).rev() {
        let start = index * 8;
        let draw = entropy
            .get(start..start + 8)
            .and_then(|bytes| <[u8; 8]>::try_from(bytes).ok())
            .map(u64::from_le_bytes)
            .ok_or(Error::Internal)?;
        let bound = u64::try_from(index + 1).map_err(|_| Error::Internal)?;
        let other = usize::try_from(draw % bound).map_err(|_| Error::Internal)?;
        order.swap(index, other);
    }
    let mut seen = HashSet::with_capacity(order.len());
    let mut allocated = Vec::with_capacity(order.len());
    for recipient in order {
        let reference = loop {
            let mut bytes = [0; 16];
            fill(&mut bytes)?;
            let candidate = ParticipantReference::from_random(bytes);
            if seen.insert(candidate.clone()) {
                break candidate;
            }
        };
        allocated.push((recipient, reference));
    }
    Ok(allocated)
}

/// Participant allocation, resolution, observation and removal for one provider connection.
/// The invoking module supplies `resource_error` and an `events::record` writer.
macro_rules! repository {
    ($connection:ty, $postgres:expr) => {
        use crate::database::events::{NewEvent, Subject};
        use crate::database::participants::{
            CAMPAIGN_REMOVAL, EVENT_COUNT, PARTICIPANT, RECEIPT, RECEIPT_EXISTS, RECIPIENT,
            RESOLVE, allocation,
        };
        use ruphish_application::{
            interactions::{Action, check_event_capacity},
            reporting::{CampaignId, Participant, ParticipantId, RecipientId},
            resources::Error,
        };

        fn sql(statement: &str) -> sqlx::AssertSqlSafe<String> {
            sqlx::AssertSqlSafe(crate::sql::placeholders(statement, $postgres))
        }

        /// Allocate one participant per audience row in the caller's launch transaction.
        pub(super) async fn allocate(
            c: &mut $connection,
            campaign: CampaignId,
            recipients: &[RecipientId],
        ) -> Result<(), Error> {
            for (recipient, reference) in allocation(recipients)? {
                sqlx::query(sql(PARTICIPANT))
                    .bind(campaign.get())
                    .bind(reference.as_str())
                    .execute(&mut *c)
                    .await
                    .map_err(super::resource_error)?;
                let linked = sqlx::query(sql(RECIPIENT))
                    .bind(recipient.get())
                    .bind(campaign.get())
                    .bind(reference.as_str())
                    .execute(&mut *c)
                    .await
                    .map_err(super::resource_error)?;
                if linked.rows_affected() != 1 {
                    return Err(Error::Internal);
                }
            }
            Ok(())
        }

        /// The participant allocated for `recipient` in `campaign`; none when the row has
        /// none there.
        pub(super) async fn resolve(
            c: &mut $connection,
            campaign: CampaignId,
            recipient: RecipientId,
        ) -> Result<Option<Participant>, sqlx::Error> {
            let id: Option<i64> = sqlx::query_scalar(sql(RESOLVE))
                .bind(recipient.get())
                .bind(campaign.get())
                .fetch_optional(c)
                .await?;
            Ok(id.map(|id| Participant::resolved(campaign, ParticipantId::new(id))))
        }

        /// The event subject for `recipient` in `campaign`; a row without a participant there
        /// cannot record events.
        pub(super) async fn subject(
            c: &mut $connection,
            campaign: CampaignId,
            recipient: RecipientId,
        ) -> Result<Subject, sqlx::Error> {
            resolve(c, campaign, recipient)
                .await?
                .map(Subject::Participant)
                .ok_or(sqlx::Error::RowNotFound)
        }

        /// Record a participant's own request once: a repeated submission is acknowledged
        /// without a second event, and the participant's event capacity is enforced. The caller
        /// serializes the participant's observations.
        pub(super) async fn observe(
            c: &mut $connection,
            participant: Participant,
            action: &Action,
            now: i64,
        ) -> Result<(), Error> {
            if action.kind().is_none() {
                return Ok(());
            }
            let id = participant.id().get();
            let request = match action {
                Action::Submit { event_id, .. } => Some(event_id.as_str()),
                _ => None,
            };
            if let Some(request) = request {
                let duplicate: bool = sqlx::query_scalar(sql(RECEIPT_EXISTS))
                    .bind(id)
                    .bind(request)
                    .fetch_one(&mut *c)
                    .await
                    .map_err(super::resource_error)?;
                if duplicate {
                    return Ok(());
                }
            }
            let count: i64 = sqlx::query_scalar(sql(EVENT_COUNT))
                .bind(id)
                .fetch_one(&mut *c)
                .await
                .map_err(super::resource_error)?;
            check_event_capacity(count, false)?;
            let time =
                ruphish_application::datetime::utc_seconds(now).map_err(|_| Error::Internal)?;
            let event = NewEvent::interaction(participant, &time, action).ok_or(Error::Internal)?;
            let event_id = super::events::record(c, &event)
                .await
                .map_err(super::resource_error)?;
            if let Some(request) = request {
                sqlx::query(sql(RECEIPT))
                    .bind(id)
                    .bind(request)
                    .bind(event_id)
                    .execute(&mut *c)
                    .await
                    .map_err(super::resource_error)?;
            }
            Ok(())
        }

        /// Remove a campaign's participants and their recipient associations.
        pub(super) async fn remove_campaign(
            c: &mut $connection,
            campaign: i64,
        ) -> Result<(), sqlx::Error> {
            for statement in CAMPAIGN_REMOVAL {
                sqlx::query(sql(statement))
                    .bind(campaign)
                    .execute(&mut *c)
                    .await?;
            }
            Ok(())
        }
    };
}
pub(crate) use repository;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "Deterministic draws and assertions")]
    use super::*;

    #[test]
    fn colliding_reference_draws_are_redrawn_until_unique() {
        let recipients: Vec<_> = [11, 12, 13].map(RecipientId::new).to_vec();
        // The order draw, then references 1, 1, 1, 2 and 3: two draws collide with the first.
        let mut draws = [0, 1, 1, 1, 2, 3].into_iter();
        let allocated = allocation_from(&recipients, |bytes| {
            bytes.fill(draws.next().unwrap());
            Ok(())
        })
        .unwrap();
        assert_eq!(draws.next(), None, "every collision was redrawn");
        let references: Vec<_> = allocated
            .iter()
            .map(|(_, r)| r.as_str().to_owned())
            .collect();
        assert_eq!(
            references,
            ["01", "02", "03"].map(|byte| byte.repeat(16)),
            "each participant receives the next unused reference"
        );
        let mut assigned: Vec<_> = allocated.iter().map(|(r, _)| r.get()).collect();
        assigned.sort_unstable();
        assert_eq!(assigned, [11, 12, 13], "every recipient is allocated once");
    }

    #[test]
    fn unavailable_randomness_allocates_nothing() {
        let recipients = [RecipientId::new(11), RecipientId::new(12)];
        assert!(matches!(
            allocation_from(&recipients, |_| Err(Error::Internal)),
            Err(Error::Internal)
        ));
    }
}
