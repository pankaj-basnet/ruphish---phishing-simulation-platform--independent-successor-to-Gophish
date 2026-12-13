//! MySQL event writer; the webhook outbox shares the writer's transaction.
use crate::database::events::NewEvent;
use sqlx::MySqlConnection;

/// Persist one event, enqueue its webhook jobs, and return its identity.
pub(super) async fn record(
    c: &mut MySqlConnection,
    event: &NewEvent<'_>,
) -> Result<i64, sqlx::Error> {
    use super::InsertId;
    let v = event.values()?;
    let statement = event.statement(false);
    let mut query = sqlx::query(sqlx::AssertSqlSafe(statement))
        .bind(v.time)
        .bind(v.kind)
        .bind(v.metadata)
        .bind(v.source)
        .bind(v.client)
        .bind(v.create_key);
    if let Some(participant) = v.participant {
        query = query.bind(participant);
    }
    let done = query.bind(v.campaign).execute(&mut *c).await?;
    if done.rows_affected() != 1 {
        return Err(sqlx::Error::RowNotFound);
    }
    let id = done.insert_id()?;
    if event.published() {
        sqlx::query(sqlx::AssertSqlSafe(crate::database::events::outbox(false)))
            .bind(id)
            .execute(c)
            .await?;
    }
    Ok(id)
}

/// Remove a campaign's events with their outbox rows and legacy attributions.
pub(super) async fn remove_campaign(
    c: &mut MySqlConnection,
    campaign: i64,
) -> Result<(), sqlx::Error> {
    for statement in crate::database::events::campaign_removal(false) {
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(campaign)
            .execute(&mut *c)
            .await?;
    }
    Ok(())
}
