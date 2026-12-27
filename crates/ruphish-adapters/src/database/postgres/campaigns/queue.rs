//! Durable claims distinguish safe preparation recovery from uncertain submission.
use crate::database::postgres::campaigns::*;
use ruphish_application::delivery::MessageInput;

#[async_trait::async_trait]
impl Queue for Campaigns {
    async fn release(&self, claim: &Claim, now: i64) -> Result<bool, Error> {
        let mut tx = crate::database::postgres::locks::write(&self.pool)
            .await
            .map_err(storage)?;
        if !crate::database::postgres::locks::campaign(&mut tx, claim.campaign_id, true)
            .await
            .map_err(storage)?
        {
            return Ok(false);
        }
        let changed=sqlx::query("UPDATE ruphish_delivery SET state='ready',generation=generation+1,lease_until=0 WHERE result_id=$1 AND generation=$2 AND state='preparing'").bind(claim.result_id).bind(claim.generation).execute(&mut *tx).await.map_err(storage)?.rows_affected()==1;
        if changed {
            sqlx::query("UPDATE ruphish_delivery_attempt SET state='cancelled',finished=$1 WHERE result_id=$2 AND generation=$3").bind(now).bind(claim.result_id).bind(claim.generation).execute(&mut *tx).await.map_err(storage)?;
        }
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
        Ok(changed)
    }
    async fn claim(&self, now: i64) -> Result<Option<Claim>, Error> {
        recover(&self.pool, now).await?;
        let mut tx = crate::database::postgres::locks::write(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::postgres::locks::guard(&mut tx, "delivery-claims")
            .await
            .map_err(storage)?;
        let active: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM ruphish_delivery WHERE state IN ('preparing','submitting')",
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
        if active >= 4 {
            tx.commit()
                .await
                .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
            return Ok(None);
        }
        let row = candidate(&mut tx, now, None).await?;
        let Some(row) = row else {
            tx.commit()
                .await
                .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
            return Ok(None);
        };
        let candidate_id: i64 = row.try_get("result_id").map_err(storage)?;
        let campaign_id: i64 = row.try_get("campaign_id").map_err(storage)?;
        if !crate::database::postgres::locks::campaign(&mut tx, campaign_id, true)
            .await
            .map_err(storage)?
        {
            return Ok(None);
        }
        let Some(row) = candidate(&mut tx, now, Some(candidate_id)).await? else {
            return Ok(None);
        };
        let id: i64 = row.try_get("result_id").map_err(storage)?;

        let template_id: i64 = row.try_get("template_id").map_err(storage)?;
        let profile_id: i64 = row.try_get("smtp_id").map_err(storage)?;
        let frozen = snapshot(&mut tx, row.try_get("campaign_id").map_err(storage)?).await?;
        let selected = async {
            if frozen.template.id == 0 {
                return Err(Error::NotFound("Template"));
            }
            Ok::<_, Error>((
                frozen.template(),
                crate::database::postgres::resources::load(&mut tx, Kind::Profile, profile_id)
                    .await?,
            ))
        }
        .await;
        let (template, profile) = match selected {
            Ok(v) => v,
            Err(Error::NotFound(_)) => {
                sqlx::query("UPDATE ruphish_delivery SET state='blocked',code='campaign_resource_missing' WHERE result_id=$1").bind(id).execute(&mut *tx).await.map_err(storage)?;
                tx.commit()
                    .await
                    .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        let revisions = [
            template.modified_date.clone(),
            profile.modified_date.clone(),
        ];
        let Content::Template(template) = template.content else {
            return Err(Error::Internal);
        };
        let Content::Profile(profile) = profile.content else {
            return Err(Error::Internal);
        };
        let profile = frozen.apply_sender(profile);
        let generation = row.try_get::<i64, _>("generation").map_err(storage)? + 1;
        let campaign_id = row.try_get("campaign_id").map_err(storage)?;
        let message_id = format!("{}@ruphish.local", random()?);
        sqlx::query("UPDATE ruphish_delivery SET state='preparing',generation=$1,lease_until=$2,last_claim=$3,profile_revision=(SELECT s.modified_date FROM smtp s JOIN campaigns c ON c.smtp_id=s.id WHERE c.id=ruphish_delivery.campaign_id) WHERE result_id=$4").bind(generation).bind(now+900).bind(now).bind(id).execute(&mut *tx).await.map_err(storage)?;
        sqlx::query("INSERT INTO ruphish_delivery_attempt(result_id,generation,started,state,message_id,resource_revision) VALUES($1,$2,$3,'preparing',$4,$5)").bind(id).bind(generation).bind(now).bind(&message_id).bind(format!("template:{template_id}@{};profile:{profile_id}@{}",revisions[0],revisions[1])).execute(&mut *tx).await.map_err(storage)?;
        sqlx::query("UPDATE campaigns SET status='In progress' WHERE id=$1 AND status='Queued'")
            .bind(campaign_id)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        let message = MessageInput {
            track_opens: row.try_get("track_opens").map_err(storage)?,
            message_id: Some(message_id),
            recipient: Recipient {
                email: text(&row, "email")?,
                first_name: text(&row, "first_name")?,
                last_name: text(&row, "last_name")?,
                position: text(&row, "position")?,
            },
            template,
            template_id,
            page_id: row.try_get("page_id").map_err(storage)?,
            profile,
            url: text(&row, "url")?,
            rid: text(&row, "r_id")?,
        };
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
        Ok(Some(Claim {
            result_id: id,
            campaign_id,
            generation,
            revisions,
            message,
        }))
    }
    async fn arm(&self, claim: &Claim, now: i64) -> Result<bool, Error> {
        let mut tx = crate::database::postgres::locks::write(&self.pool)
            .await
            .map_err(storage)?;
        if !crate::database::postgres::locks::campaign(&mut tx, claim.campaign_id, true)
            .await
            .map_err(storage)?
        {
            return Ok(false);
        }
        let active: Option<i64> =
            sqlx::query_scalar("SELECT id FROM campaigns WHERE id=$1 AND status!='Completed'")
                .bind(claim.campaign_id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage)?;
        let Some(_) = active else { return Ok(false) };
        // Durable submission-authorization boundary (#117 item 2, #118). A pause that
        // committed before this check blocks the attempt here even though claim()
        // (via the CANDIDATE query's hold filter) let it through earlier; a pause
        // that lands after this check does not recall an attempt that already armed.
        if sending_paused(&mut tx, claim.campaign_id).await? {
            tx.commit()
                .await
                .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
            return Ok(false);
        }
        let domain_ready:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM ruphish_campaign_domains cd JOIN ruphish_domains d ON d.id=cd.domain_id WHERE cd.campaign_id=$1  AND d.enabled=TRUE AND (SELECT eligible_until FROM ruphish_domain_policy WHERE id=d.id)>$2)").bind(claim.campaign_id).bind(now).fetch_one(&mut *tx).await.map_err(storage)?;
        if !domain_ready {
            return Ok(false);
        }

        let refs = sqlx::query("SELECT smtp_id FROM campaigns WHERE id=$1")
            .bind(claim.campaign_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
        let profile = crate::database::postgres::resources::load(
            &mut tx,
            Kind::Profile,
            refs.try_get("smtp_id").map_err(storage)?,
        )
        .await?;
        let valid = profile.modified_date == claim.revisions[1];
        if !valid {
            sqlx::query("UPDATE ruphish_delivery_attempt SET state='cancelled',finished=$1 WHERE result_id=$2 AND generation=$3 AND state='preparing'").bind(now).bind(claim.result_id).bind(claim.generation).execute(&mut *tx).await.map_err(storage)?;
            sqlx::query("UPDATE ruphish_delivery SET state='ready',generation=generation+1,lease_until=0 WHERE result_id=$1 AND generation=$2 AND state='preparing'").bind(claim.result_id).bind(claim.generation).execute(&mut *tx).await.map_err(storage)?;
            tx.commit()
                .await
                .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
            return Ok(false);
        }
        let changed=sqlx::query("UPDATE ruphish_delivery SET state='submitting',lease_until=$1 WHERE result_id=$2 AND generation=$3 AND state='preparing' AND lease_until>$4").bind(now+1200).bind(claim.result_id).bind(claim.generation).bind(now).execute(&mut *tx).await.map_err(storage)?.rows_affected()==1;
        if changed {
            sqlx::query("UPDATE ruphish_delivery_attempt SET state='submitting' WHERE result_id=$1 AND generation=$2").bind(claim.result_id).bind(claim.generation).execute(&mut *tx).await.map_err(storage)?;
        }
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
        Ok(changed)
    }
    async fn finish(
        &self,
        claim: &Claim,
        outcome: Result<(), DeliveryFailure>,
        now: i64,
    ) -> Result<(), Error> {
        let mut tx = crate::database::postgres::locks::write(&self.pool)
            .await
            .map_err(storage)?;
        if !crate::database::postgres::locks::campaign(&mut tx, claim.campaign_id, true)
            .await
            .map_err(storage)?
        {
            return Ok(());
        }
        let row=sqlx::query("SELECT d.*,c.status AS campaign_status,c.smtp_id FROM ruphish_delivery d JOIN campaigns c ON c.id=d.campaign_id WHERE d.result_id=$1 AND d.generation=$2 AND d.state IN ('preparing','submitting','unknown') FOR UPDATE").bind(claim.result_id).bind(claim.generation).fetch_optional(&mut *tx).await.map_err(storage)?;
        let Some(row) = row else { return Ok(()) };
        let current = text(&row, "state")?;
        let retries = u32::try_from(row.try_get::<i64, _>("retries").map_err(storage)?)
            .map_err(|_| Error::Internal)?;
        let Some(DeliveryUpdate {
            state,
            next,
            count,
            code,
            stage,
            smtp_code,
            cooldown,
        }) = crate::campaigns::preparation::delivery_update(
            &current,
            text(&row, "campaign_status")? == "Completed",
            retries,
            now,
            &outcome,
        )?
        else {
            return Ok(());
        };
        sqlx::query("UPDATE ruphish_delivery SET state=$1,due=$2,retries=$3,lease_until=0,code=$4,stage=$5,smtp_code=$6 WHERE result_id=$7 AND generation=$8").bind(state.as_str()).bind(next).bind(i64::from(count)).bind(code).bind(&stage).bind(smtp_code.map(i64::from)).bind(claim.result_id).bind(claim.generation).execute(&mut *tx).await.map_err(storage)?;
        sqlx::query("UPDATE ruphish_delivery_attempt SET state=$1,finished=$2,stage=$3,smtp_code=$4 WHERE result_id=$5 AND generation=$6").bind(state.as_str()).bind(now).bind(stage).bind(smtp_code.map(i64::from)).bind(claim.result_id).bind(claim.generation).execute(&mut *tx).await.map_err(storage)?;
        if cooldown {
            sqlx::query("INSERT INTO ruphish_profile_cooldown VALUES($1,$2,$3,$4) ON CONFLICT (profile_id) DO UPDATE SET until_time=GREATEST(ruphish_profile_cooldown.until_time,excluded.until_time),revision=excluded.revision,blocked=excluded.blocked").bind(row.try_get::<i64,_>("smtp_id").map_err(storage)?).bind(next).bind(text(&row,"profile_revision")?).bind(state == DeliveryState::Blocked).execute(&mut *tx).await.map_err(storage)?;
        }
        let subject = crate::database::postgres::participants::subject(
            &mut tx,
            ruphish_domain::reporting::CampaignId::new(claim.campaign_id),
            ruphish_domain::reporting::RecipientId::new(claim.result_id),
        )
        .await
        .map_err(storage)?;
        events::record(
            &mut tx,
            &NewEvent::delivery(subject, &stamp(now)?, outcome.is_err().then_some(code)),
        )
        .await
        .map_err(storage)?;
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
        Ok(())
    }
}

/// Read the campaign-owned sending hold inside the current transaction.
/// Absence of a row means "resumed" (pre-#118 campaigns upgrade without a hold).
async fn sending_paused(tx: &mut PgConnection, campaign_id: i64) -> Result<bool, Error> {
    let state: Option<String> =
        sqlx::query_scalar("SELECT state FROM ruphish_sending_hold WHERE campaign_id=$1")
            .bind(campaign_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage)?;
    Ok(state.as_deref() == Some("paused"))
}

async fn recover(pool: &PgPool, now: i64) -> Result<(), Error> {
    let campaigns:Vec<i64>=sqlx::query_scalar("SELECT DISTINCT campaign_id FROM ruphish_delivery WHERE state IN ('preparing','submitting') AND lease_until<=$1 ORDER BY campaign_id LIMIT 100").bind(now).fetch_all(pool).await.map_err(storage)?;
    for campaign in campaigns {
        let mut tx = crate::database::postgres::locks::write(pool)
            .await
            .map_err(storage)?;
        if !crate::database::postgres::locks::campaign(&mut tx, campaign, true)
            .await
            .map_err(storage)?
        {
            continue;
        }
        sqlx::query(crate::database::postgres::worker_sql::DELIVERY_PREPARING)
            .bind(now)
            .bind(now)
            .bind(campaign)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        sqlx::query("UPDATE ruphish_delivery SET state='ready',lease_until=0 WHERE state='preparing' AND lease_until<=$1 AND campaign_id=$2").bind(now).bind(campaign).execute(&mut *tx).await.map_err(storage)?;
        sqlx::query(crate::database::postgres::worker_sql::DELIVERY_SUBMITTING)
            .bind(now)
            .bind(now)
            .bind(campaign)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        let lost: Vec<i64> = sqlx::query_scalar("SELECT result_id FROM ruphish_delivery WHERE state='submitting' AND lease_until<=$1 AND campaign_id=$2 ORDER BY result_id").bind(now).bind(campaign).fetch_all(&mut *tx).await.map_err(storage)?;
        let time = stamp(now)?;
        for result in lost {
            let subject = crate::database::postgres::participants::subject(
                &mut tx,
                ruphish_domain::reporting::CampaignId::new(campaign),
                ruphish_domain::reporting::RecipientId::new(result),
            )
            .await
            .map_err(storage)?;
            events::record(&mut tx, &NewEvent::outcome_unknown(subject, &time))
                .await
                .map_err(storage)?;
        }
        sqlx::query("UPDATE ruphish_delivery SET state='unknown',code='delivery_outcome_unknown' WHERE state='submitting' AND lease_until<=$1 AND campaign_id=$2").bind(now).bind(campaign).execute(&mut *tx).await.map_err(storage)?;
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
    }
    Ok(())
}

async fn candidate(
    c: &mut PgConnection,
    now: i64,
    id: Option<i64>,
) -> Result<Option<PgRow>, Error> {
    // Exclude any delivery whose campaign currently carries an active sending
    // hold from candidacy (#117 item 2, #118 first enforcement point). This
    // never touches queued delivery rows, their due times, or retry budgets.
    sqlx::query(crate::database::postgres::worker_sql::CANDIDATE)
        .bind(id)
        .bind(id)
        .bind(now)
        .bind(now)
        .bind(now)
        .fetch_optional(c)
        .await
        .map_err(storage)
}
