//! Host-bound landing rendering and atomic engagement observations.
use ruphish_application::{
    delivery::MessageInput,
    interactions::*,
    resources::{Content, Error, Profile, Recipient, Template},
};
use sqlx::{PgPool, Row};

pub struct Interactions {
    pool: PgPool,
}
impl Interactions {
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}
fn storage(error: sqlx::Error) -> Error {
    crate::database::postgres::resource_error(error)
}
fn missing() -> Error {
    Error::NotFound("Interaction")
}
#[async_trait::async_trait]
impl Persistence for Interactions {
    async fn learning_page(&self, origin: &str, public_id: &str) -> Result<String, Error> {
        let frozen: Option<String> = sqlx::query_scalar("SELECT c.frozen_content FROM campaigns c JOIN ruphish_campaign_domains cd ON cd.campaign_id=c.id JOIN ruphish_domains d ON d.id=cd.domain_id JOIN ruphish_domain_policy dp ON dp.id=d.id WHERE c.learning_public_id=$1 AND d.origin=$2 AND d.enabled=TRUE AND dp.serves").bind(public_id).bind(origin).fetch_optional(&self.pool).await.map_err(storage)?;
        if let Some(frozen) = frozen {
            return crate::campaigns::snapshot::Snapshot::decode(&frozen)?
                .learning_html
                .ok_or_else(missing);
        }
        sqlx::query_scalar("SELECT p.html FROM ruphish_learning_pages p WHERE p.public_id=$1 AND EXISTS(SELECT 1 FROM ruphish_domains d JOIN ruphish_domain_policy dp ON dp.id=d.id WHERE d.origin=$2 AND d.enabled=TRUE AND dp.serves)")
            .bind(public_id).bind(origin).fetch_optional(&self.pool).await.map_err(storage)?.ok_or_else(missing)
    }
    async fn snapshot(&self, origin: &str, rid: &str, action: &Action) -> Result<Snapshot, Error> {
        let mut tx = crate::database::postgres::locks::snapshot(&self.pool)
            .await
            .map_err(storage)?;
        let row=sqlx::query("SELECT r.id AS result_id,r.campaign_id,r.user_id,r.email,r.first_name,r.last_name,r.position,dl.due,c.url,c.page_id,c.smtp_id,c.template_id,cp.redirect_url,cp.learning_page_id,cp.track_opens,c.learning_public_id FROM results r JOIN ruphish_delivery dl ON dl.result_id=r.id JOIN campaigns c ON c.id=r.campaign_id AND c.user_id=r.user_id JOIN ruphish_campaign_domains cd ON cd.campaign_id=c.id JOIN ruphish_domains d ON d.id=cd.domain_id JOIN ruphish_campaign_policy cp ON cp.campaign_id=c.id WHERE r.r_id=$1 AND c.status!='Completed' AND d.origin=$2 AND d.enabled=TRUE AND (SELECT serves FROM ruphish_domain_policy WHERE id=d.id)").bind(rid).bind(origin).fetch_all(&mut *tx).await.map_err(storage)?;
        if row.len() != 1 {
            return Err(missing());
        }
        let row = &row[0];
        let campaign_id: i64 = row.try_get("campaign_id").map_err(storage)?;
        // The interaction's subject is resolved once here; recording uses only this participant.
        let participant = crate::database::postgres::participants::resolve(
            &mut tx,
            ruphish_domain::reporting::CampaignId::new(campaign_id),
            ruphish_domain::reporting::RecipientId::new(row.try_get("result_id").map_err(storage)?),
        )
        .await
        .map_err(storage)?
        .ok_or_else(missing)?;
        let text = |key: &str| {
            row.try_get::<Option<String>, _>(key)
                .map(|v| v.unwrap_or_default())
                .map_err(storage)
        };
        let email = text("email")?;
        let mut rendering = None;
        if matches!(action, Action::View { .. } | Action::Submit { .. }) {
            let frozen =
                crate::database::postgres::campaigns::snapshot(&mut tx, campaign_id).await?;
            let resource = frozen.page();
            if resource.id == 0 {
                return Err(missing());
            }
            let Content::Page(page) = resource.content else {
                return Err(Error::Internal);
            };
            let message = MessageInput {
                track_opens: row.try_get("track_opens").map_err(storage)?,
                message_id: None,
                recipient: Recipient {
                    email,
                    first_name: text("first_name")?,
                    last_name: text("last_name")?,
                    position: text("position")?,
                },
                template: Template {
                    envelope_sender: frozen.template.content.envelope_sender,
                    ..Default::default()
                },
                template_id: 0,
                page_id: resource.id,
                profile: Profile {
                    from_address: frozen.sender.content.from_address,
                    ..Default::default()
                },
                url: text("url")?,
                rid: rid.into(),
            };
            rendering = Some(RenderInput {
                message,
                redirect: if row
                    .try_get::<Option<i64>, _>("learning_page_id")
                    .map_err(storage)?
                    .is_some()
                {
                    let public_id = text("learning_public_id")?;
                    format!("/learn/{public_id}")
                } else {
                    text("redirect_url")?
                },
                source: matches!(action, Action::View { .. }).then_some(page.html),
            });
        }
        let send_date =
            ruphish_application::datetime::utc_seconds(row.try_get("due").map_err(storage)?)
                .map_err(|_| Error::Internal)?;
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
        Ok(Snapshot {
            participant,
            send_date,
            rendering,
        })
    }
    async fn record(
        &self,
        snapshot: &Snapshot,
        origin: &str,
        action: &Action,
        now: i64,
    ) -> Result<(), Error> {
        let participant = snapshot.participant;
        let (participant_id, campaign_id) = (participant.id().get(), participant.campaign().get());
        let mut tx = crate::database::postgres::locks::write(&self.pool)
            .await
            .map_err(storage)?;
        if !crate::database::postgres::locks::campaign(&mut tx, campaign_id, false)
            .await
            .map_err(storage)?
        {
            return Err(missing());
        }
        sqlx::query("SELECT c.id,d.id FROM campaigns c JOIN ruphish_campaign_domains cd ON cd.campaign_id=c.id JOIN ruphish_domains d ON d.id=cd.domain_id WHERE c.id=$1 FOR SHARE")
            .bind(campaign_id).fetch_optional(&mut *tx).await.map_err(storage)?;
        // Serialize this participant's observations for receipt deduplication.
        sqlx::query("SELECT id FROM ruphish_participants WHERE id=$1 FOR UPDATE")
            .bind(participant_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage)?;
        // Completion and disabling must win over a render that started earlier.
        let active:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM campaigns c JOIN ruphish_campaign_domains cd ON cd.campaign_id=c.id JOIN ruphish_domains d ON d.id=cd.domain_id WHERE c.id=$1 AND c.status!='Completed' AND d.enabled=TRUE AND (SELECT serves FROM ruphish_domain_policy WHERE id=d.id) AND d.origin=$2)").bind(campaign_id).bind(origin).fetch_one(&mut *tx).await.map_err(storage)?;
        if !active {
            return Err(missing());
        }
        if matches!(action, Action::Open) {
            let track_opens: bool = sqlx::query_scalar(
                "SELECT track_opens FROM ruphish_campaign_policy WHERE campaign_id=$1",
            )
            .bind(campaign_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
            if !track_opens {
                return Ok(());
            }
        }
        crate::database::postgres::participants::observe(&mut tx, participant, action, now).await?;
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))?;
        Ok(())
    }
}
