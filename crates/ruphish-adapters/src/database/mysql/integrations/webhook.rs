//! Atomic webhook claims and fenced outcome persistence.
use crate::database::mysql::InsertId;
use crate::database::mysql::integrations::Integrations;
use crate::database::mysql::integrations::db;
use crate::database::mysql::integrations::text;
use ruphish_application::{
    integrations::{Worker, work::*},
    resources::Error,
};
use sqlx::Row;
crate::integrations::payload::repository!(sqlx::MySqlConnection, false);
#[async_trait::async_trait]
impl Worker for Integrations {
    async fn tick(&self) -> Result<(), Error> {
        let (hooks, mail) = tokio::join!(self.deliver_webhooks(), self.poll_mailboxes());
        hooks?;
        mail
    }
    async fn deliver_webhooks(&self) -> Result<(), Error> {
        crate::integrations::webhooks(self, &self.policy).await
    }
    async fn poll_mailboxes(&self) -> Result<(), Error> {
        crate::integrations::mailboxes(self, &self.policy).await
    }
}
#[async_trait::async_trait]
impl WebhookQueue for Integrations {
    async fn claim_webhook(&self, clock: i64) -> Result<Option<WebhookClaim>, Error> {
        let mut tx = crate::database::mysql::locks::write(&self.pool)
            .await
            .map_err(db)?;
        // Each webhook delivers one job at a time. A claimer skips a webhook another claimer
        // holds and takes the next one with due work, so concurrent claimers never idle on a
        // single webhook while other webhooks wait.
        let candidates: Vec<i64> = sqlx::query_scalar("SELECT j.webhook_id FROM ruphish_webhook_jobs j JOIN webhooks w ON w.id=j.webhook_id AND w.is_active=1 AND (SELECT webhooks_enabled FROM ruphish_settings WHERE id=1) JOIN ruphish_webhook_state s ON s.webhook_id=w.id AND s.revision=j.revision WHERE (j.state IN ('queued','retry') AND j.due<=?) OR (j.state='running' AND j.lease<=?) GROUP BY j.webhook_id ORDER BY min(j.due),min(j.id)").bind(clock).bind(clock).fetch_all(&mut *tx).await.map_err(db)?;
        let mut claimed = None;
        for webhook in candidates {
            if sqlx::query(
                "SELECT id FROM webhooks WHERE id=? AND is_active=1 FOR UPDATE SKIP LOCKED",
            )
            .bind(webhook)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?
            .is_none()
            {
                continue;
            }
            let expired:Vec<i64> = sqlx::query_scalar("SELECT id FROM ruphish_webhook_jobs WHERE webhook_id=? AND state='running' AND lease<=? FOR UPDATE").bind(webhook).bind(clock).fetch_all(&mut *tx).await.map_err(db)?;
            for id in expired {
                sqlx::query("UPDATE ruphish_webhook_jobs SET state=CASE WHEN attempt>=8 THEN 'failed' ELSE 'retry' END,code='outcome_unconfirmed' WHERE id=?").bind(id).execute(&mut *tx).await.map_err(db)?;
                sqlx::query(crate::database::mysql::worker_sql::WEBHOOK)
                    .bind(clock)
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
            }
            let job:Option<i64> = sqlx::query_scalar("SELECT j.id FROM ruphish_webhook_jobs j WHERE j.webhook_id=? AND j.state IN ('queued','retry') AND j.due<=? AND EXISTS(SELECT 1 FROM ruphish_webhook_state s WHERE s.webhook_id=j.webhook_id AND s.revision=j.revision) ORDER BY j.due,j.id LIMIT 1 FOR UPDATE SKIP LOCKED").bind(webhook).bind(clock).fetch_optional(&mut *tx).await.map_err(db)?;
            if job.is_some() {
                claimed = job;
                break;
            }
        }
        let Some(job) = claimed else {
            tx.commit()
                .await
                .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
                SELECT j.id AS job,j.event_id,j.attempt,w.url,w.secret
                FROM ruphish_webhook_jobs j
                JOIN webhooks w ON w.id=j.webhook_id
                JOIN ruphish_webhook_state s ON s.webhook_id=w.id
                AND s.revision=j.revision
                JOIN events e ON e.id=j.event_id
                WHERE j.id=? AND j.state IN ('queued','retry')
                AND j.due<=?
                AND w.is_active=1 AND (SELECT webhooks_enabled FROM ruphish_settings WHERE id=1)
                ORDER BY j.due,j.id LIMIT 1
            "#,
        )
        .bind(job)
        .bind(clock)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db)?;
        let Some(r) = row else {
            tx.commit()
                .await
                .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
            return Ok(None);
        };
        let id: i64 = r.try_get("job").map_err(db)?;
        let event: i64 = r.try_get("event_id").map_err(db)?;
        let attempt: i64 = r.try_get::<i64, _>("attempt").map_err(db)? + 1;
        // Built once per attempt from allowlisted event fields in the campaign's reporting mode.
        let body = match payload(&mut tx, event).await {
            Ok(body) => body,
            // Unpresentable state ends this job with a stored reason: it is never sent with another identity,
            // and it does not hold up the jobs behind it.
            Err(Error::Internal) => {
                sqlx::query("UPDATE ruphish_webhook_jobs SET state='failed',code=? WHERE id=?")
                    .bind(crate::integrations::payload::UNPRESENTABLE)
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
                tx.commit()
                    .await
                    .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        sqlx::query("UPDATE ruphish_webhook_jobs SET state='running',attempt=?,lease=? WHERE id=?")
            .bind(attempt)
            .bind(clock + 30)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let run = sqlx::query(
            "INSERT INTO ruphish_webhook_attempts(job_id,attempt,started) VALUES(?,?,?)",
        )
        .bind(id)
        .bind(attempt)
        .bind(clock)
        .execute(&mut *tx)
        .await
        .map_err(db)?
        .insert_id()
        .map_err(db)?;
        let url = text(&r, "url")?;
        let secret = text(&r, "secret")?;
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(Some(WebhookClaim {
            id,
            run,
            event,
            attempt,
            url,
            secret,
            body,
        }))
    }
    async fn webhook_current(&self, claim: &WebhookClaim, now: i64) -> Result<bool, Error> {
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM ruphish_webhook_jobs j JOIN webhooks w ON w.id=j.webhook_id JOIN ruphish_webhook_state s ON s.webhook_id=w.id AND s.revision=j.revision JOIN ruphish_webhook_attempts a ON a.job_id=j.id AND a.attempt=j.attempt WHERE j.id=? AND j.attempt=? AND a.id=? AND a.finished IS NULL AND j.state='running' AND j.lease>? AND w.is_active=1 AND (SELECT webhooks_enabled FROM ruphish_settings WHERE id=1))")
            .bind(claim.id).bind(claim.attempt).bind(claim.run).bind(now)
            .fetch_one(&self.pool).await.map_err(db)
    }
    async fn finish_webhook(
        &self,
        claim: &WebhookClaim,
        outcome: WebhookCompletion,
        done: i64,
    ) -> Result<(), Error> {
        let (id, attempt, run) = (claim.id, claim.attempt, claim.run);
        let mut tx = crate::database::mysql::locks::write(&self.pool)
            .await
            .map_err(db)?;
        let owned = sqlx::query(
            r#"
                UPDATE ruphish_webhook_jobs
                SET state=?,code=?,due=?,lease=0
                WHERE id=?
                AND attempt=?
                AND state='running'
            "#,
        )
        .bind(outcome.state)
        .bind(outcome.code)
        .bind(outcome.due)
        .bind(id)
        .bind(attempt)
        .execute(&mut *tx)
        .await
        .map_err(db)?
        .rows_affected()
            == 1;
        sqlx::query(
            r#"
                UPDATE ruphish_webhook_attempts
                SET finished=?,status=?,code=?
                WHERE id=?
                AND finished IS NULL
            "#,
        )
        .bind(done)
        .bind(outcome.status.map(i64::from))
        .bind(if owned {
            outcome.code
        } else {
            "configuration_changed"
        })
        .bind(run)
        .execute(&mut *tx)
        .await
        .map_err(db)?;
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))
    }
}
