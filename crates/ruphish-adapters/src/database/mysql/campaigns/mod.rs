//! Atomic campaign persistence and durable queue adapters.

mod directory;
mod drafts;
mod queue;

use crate::database::mysql::InsertId;
use crate::database::{events::NewEvent, mysql::events};
use ruphish_domain::{events::Kind as EventKind, reporting::Mode as ReportingMode};

mod idempotency {
    crate::campaigns::idempotency::repository!(sqlx::MySqlConnection, false);
}
use ruphish_application::campaign::idempotency::Operation;

use ruphish_application::datetime;
use ruphish_application::{
    auth::Identity,
    campaign::*,
    resources::{Content, Error, Kind, Page, Profile, Recipient, Resource, Template},
};
use sqlx::{MySqlConnection, MySqlPool, Row, mysql::MySqlRow};

/// Campaign adapter shares the startup-owned database pool.
#[derive(Clone)]
pub struct Campaigns {
    pub(super) pool: MySqlPool,
    content_work: ruphish_application::content_work::ContentWork,
}
impl Campaigns {
    /// Use the existing startup/migration lifetime.
    pub fn new(
        pool: MySqlPool,
        content_work: ruphish_application::content_work::ContentWork,
    ) -> Self {
        Self { pool, content_work }
    }
}
fn storage(error: sqlx::Error) -> Error {
    crate::database::mysql::resource_error(error)
}
fn text(row: &MySqlRow, key: &str) -> Result<String, Error> {
    Ok(row
        .try_get::<Option<String>, _>(key)
        .map_err(storage)?
        .unwrap_or_default())
}
fn stamp(seconds: i64) -> Result<String, Error> {
    datetime::utc_seconds(seconds).map_err(|_| Error::Invalid("Invalid campaign date".into()))
}
const ZERO: &str = "0001-01-01T00:00:00Z";
fn random() -> Result<String, Error> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| Error::Internal)?;
    Ok(hex::encode(bytes))
}
async fn selection(c: &mut MySqlConnection, kind: Kind, s: &Selection) -> Result<Resource, Error> {
    let resource = crate::database::mysql::resources::load(c, kind, s.id).await?;
    if s.revision
        .as_ref()
        .is_some_and(|v| v != &resource.revision.to_string())
    {
        return Err(Error::Changed);
    }
    Ok(resource)
}
async fn prepare_authorized(
    work: &ruphish_application::content_work::ContentWork,
    c: &mut MySqlConnection,
    input: &Create,
    now: i64,
) -> Result<Prepared, Error> {
    crate::database::text::bounded(&input.name, 255)?;
    let launch = ruphish_application::campaign::preparation::validate(input, now)?;
    let mut groups = Vec::new();
    let mut audience = ruphish_application::campaign::preparation::AudienceBuilder::default();
    for s in &input.groups {
        groups.push(audience.add_group(selection(c, Kind::Group, s).await?)?);
    }
    let ruphish_application::campaign::preparation::Audience {
        recipients,
        conflicts,
        conflict_count,
    } = audience.finish()?;
    let template = selection(c, Kind::Template, &input.template).await?;
    let page = selection(c, Kind::Page, &input.page).await?;
    let profile = selection(c, Kind::Profile, &input.profile).await?;
    if !crate::database::mysql::profile_diagnostics::eligible(c, profile.id).await? {
        return Err(Error::ProfileTestRequired);
    }
    let policy = ruphish_application::campaign::preparation::policy(input, &page)?;
    let learning = if let Some(id) = policy.learning_page_id {
        Some(
            selection(
                c,
                Kind::LearningPage,
                &Selection {
                    id,
                    revision: input.learning_revision.clone(),
                },
            )
            .await?,
        )
    } else {
        None
    };
    // Validate syntax using the same renderer; recipient-dependent failures are still
    // checked before every individual submission.
    let source = input.url.clone();
    let url = work
        .run(move || crate::campaigns::preparation::url(&source))
        .await?;
    let domain_id = crate::database::mysql::domains::eligible(c, &url, now).await?;
    let (page, policy) =
        crate::campaigns::preparation::validate_content(work, page, policy, url).await?;
    Ok(Prepared {
        learning,
        domain_id,
        conflicts,
        conflict_count,
        groups,
        template,
        page,
        profile,
        recipients,
        policy,
        launch,
    })
}
pub(super) async fn snapshot(
    c: &mut MySqlConnection,
    id: i64,
) -> Result<crate::campaigns::snapshot::Snapshot, Error> {
    let value: Option<String> =
        sqlx::query_scalar("SELECT frozen_content FROM campaigns WHERE id=?")
            .bind(id)
            .fetch_one(&mut *c)
            .await
            .map_err(storage)?;
    crate::campaigns::snapshot::Snapshot::decode(value.as_deref().ok_or(Error::Internal)?)
}
async fn missing_resource(c: &mut MySqlConnection, kind: Kind, id: i64) -> Result<Resource, Error> {
    match crate::database::mysql::resources::load(c, kind, id).await {
        Ok(r) => Ok(r),
        Err(Error::NotFound(_)) => Ok(Resource {
            attribution: Default::default(),
            revision: 0,
            id: 0,
            name: "[Deleted]".into(),
            modified_date: ZERO.into(),
            content: match kind {
                Kind::Template => Content::Template(Template::default()),
                Kind::Page => Content::Page(Page::default()),
                Kind::LearningPage => Content::LearningPage(Default::default()),
                Kind::Profile => Content::Profile(Profile::default()),
                Kind::Group => Content::Group(vec![]),
            },
        }),
        Err(e) => Err(e),
    }
}
async fn load(c: &mut MySqlConnection, id: i64) -> Result<Campaign, Error> {
    load_aggregate(c, id, true).await
}
async fn load_aggregate(
    c: &mut MySqlConnection,
    id: i64,
    include_groups: bool,
) -> Result<Campaign, Error> {
    let row = sqlx::query("SELECT * FROM campaigns WHERE id=? ")
        .bind(id)
        .fetch_optional(&mut *c)
        .await
        .map_err(storage)?
        .ok_or(Error::NotFound("Campaign"))?;
    let frozen = snapshot(c, id).await?;
    let resources = vec![frozen.template(), frozen.page(), frozen.sender()];
    let mut results = Vec::new();
    for r in sqlx::query(
        "SELECT r.id,r.r_id,r.email,r.first_name,r.last_name,r.position,d.state AS delivery,d.due \
         FROM results r LEFT JOIN ruphish_delivery d ON d.result_id=r.id \
         WHERE r.campaign_id=? ORDER BY r.id",
    )
    .bind(id)
    .fetch_all(&mut *c)
    .await
    .map_err(storage)?
    {
        results.push(RecipientResult {
            id: r.try_get("id").map_err(storage)?,
            rid: text(&r, "r_id")?,
            recipient: Recipient {
                email: text(&r, "email")?,
                first_name: text(&r, "first_name")?,
                last_name: text(&r, "last_name")?,
                position: text(&r, "position")?,
            },
            // Every recipient has a delivery; a missing row is corrupt state, not history.
            delivery: DeliveryState::from_stored(&text(&r, "delivery")?).ok_or(Error::Internal)?,
            due: r.try_get("due").map_err(storage)?,
        });
    }
    let mut events = Vec::new();
    for e in sqlx::query("SELECT * FROM event_history WHERE campaign_id=? ORDER BY id")
        .bind(id)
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
            record: None,
            recipient_id: e.try_get("recipient_id").map_err(storage)?,
            id: e.try_get("id").map_err(storage)?,
            email: text(&e, "email")?,
            time: text(&e, "time")?,
            message: text(&e, "message")?,
            details: crate::participant_privacy::details(&text(&e, "details")?),
        });
    }
    let policy = sqlx::query("SELECT * FROM ruphish_campaign_policy WHERE campaign_id=?")
        .bind(id)
        .fetch_optional(&mut *c)
        .await
        .map_err(storage)?
        .map(|p| {
            let policy = InteractionPolicy {
                track_opens: p.try_get("track_opens").map_err(storage)?,
                redirect_url: text(&p, "redirect_url")?,
                learning_page_id: p.try_get("learning_page_id").map_err(storage)?,
            };
            let mode =
                ReportingMode::from_stored(&text(&p, "reporting_mode")?).ok_or(Error::Internal)?;
            Ok::<_, Error>((policy, mode))
        })
        .transpose()?;
    // Campaigns without recorded policy predate reporting modes and are identified.
    let (policy, reporting) = policy.map_or((None, ReportingMode::Identified), |(policy, mode)| {
        (Some(policy), mode)
    });
    let mut groups = Vec::new();
    if include_groups {
        let group_ids: Vec<i64> = sqlx::query_scalar(
            "SELECT group_id FROM ruphish_campaign_groups WHERE campaign_id=? ORDER BY ordinal",
        )
        .bind(id)
        .fetch_all(&mut *c)
        .await
        .map_err(storage)?;
        for group_id in group_ids {
            match crate::database::mysql::resources::load(c, Kind::Group, group_id).await {
                Ok(r) => groups.push(r),
                Err(Error::NotFound(_)) => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(Campaign {
        attribution: crate::database::mysql::attribution::read_at(
            &row,
            "user_id",
            Some(text(&row, "created_date")?),
        )?,
        groups,
        id,
        name: text(&row, "name")?,
        status: CampaignStatus::from_stored(&text(&row, "status")?).ok_or(Error::Internal)?,
        created: text(&row, "created_date")?,
        launch: text(&row, "launch_date")?,
        send_by: text(&row, "send_by_date")?,
        completed: text(&row, "completed_date")?,
        url: text(&row, "url")?,
        resources,
        results,
        events,
        policy,
        reporting,
    })
}
async fn header(c: &mut MySqlConnection, id: i64) -> Result<CampaignHeader, Error> {
    let row=sqlx::query("SELECT c.created_date,c.user_id,c.edited_by,c.edited_at,c.id,c.name,c.status,c.launch_date,c.send_by_date,c.url,c.template_id,c.page_id,c.smtp_id,json_unquote(json_extract(c.frozen_content,'$.template.name')) AS template_name,json_unquote(json_extract(c.frozen_content,'$.template.content.subject')) AS subject,json_unquote(json_extract(c.frozen_content,'$.template.content.envelope_sender')) AS envelope_sender,json_unquote(json_extract(c.frozen_content,'$.sender.name')) AS profile_name,json_unquote(json_extract(c.frozen_content,'$.sender.content.from_address')) AS from_address,json_unquote(json_extract(c.frozen_content,'$.page.name')) AS page_name,(SELECT count(*) FROM results r WHERE r.campaign_id=c.id) AS total,p.campaign_id AS policy_id,p.redirect_url,p.learning_page_id,p.track_opens FROM campaigns c LEFT JOIN ruphish_campaign_policy p ON p.campaign_id=c.id WHERE c.id=? ").bind(id).fetch_optional(&mut *c).await.map_err(storage)?.ok_or(Error::NotFound("Campaign"))?;
    let policy_id: Option<i64> = row.try_get("policy_id").map_err(storage)?;
    let domain: Option<(i64,bool,i64)> = sqlx::query_as("SELECT d.id,d.enabled,(SELECT eligible_until FROM ruphish_domain_policy WHERE id=d.id) FROM ruphish_campaign_domains cd JOIN ruphish_domains d ON d.id=cd.domain_id  WHERE cd.campaign_id=?").bind(id).fetch_optional(&mut *c).await.map_err(storage)?;
    let domain_id = domain.map(|d| d.0);
    let domain_block = domain
        .map_or(Err("domain_not_verified"), |(_, enabled, until)| {
            ruphish_domain::domains::eligibility(
                enabled,
                until,
                ruphish_application::datetime::now().as_second(),
            )
        })
        .err()
        .map(str::to_owned);
    Ok(CampaignHeader {
        attribution: crate::database::mysql::attribution::read_at(
            &row,
            "user_id",
            Some(text(&row, "created_date")?),
        )?,
        domain_id,
        domain_block,
        id,
        name: text(&row, "name")?,
        status: CampaignStatus::from_stored(&text(&row, "status")?).ok_or(Error::Internal)?,
        launch: text(&row, "launch_date")?,
        send_by: text(&row, "send_by_date")?,
        url: text(&row, "url")?,
        template: CampaignResource {
            id: row
                .try_get::<Option<i64>, _>("template_id")
                .map_err(storage)?
                .unwrap_or(0),
            name: row.try_get("template_name").map_err(storage)?,
        },
        page: CampaignResource {
            id: row
                .try_get::<Option<i64>, _>("page_id")
                .map_err(storage)?
                .unwrap_or(0),
            name: row.try_get("page_name").map_err(storage)?,
        },
        profile: CampaignResource {
            id: row
                .try_get::<Option<i64>, _>("smtp_id")
                .map_err(storage)?
                .unwrap_or(0),
            name: row.try_get("profile_name").map_err(storage)?,
        },
        subject: row.try_get("subject").map_err(storage)?,
        profile_sender: row.try_get("from_address").map_err(storage)?,
        template_sender: row.try_get("envelope_sender").map_err(storage)?,
        total: row.try_get("total").map_err(storage)?,
        policy: policy_id
            .map(|_| {
                Ok::<_, Error>(InteractionPolicy {
                    track_opens: row.try_get("track_opens").map_err(storage)?,
                    redirect_url: text(&row, "redirect_url")?,
                    learning_page_id: row.try_get("learning_page_id").map_err(storage)?,
                })
            })
            .transpose()?,
    })
}
#[async_trait::async_trait]
impl Repository for Campaigns {
    async fn header(&self, caller: Identity, id: i64) -> Result<CampaignHeader, Error> {
        let mut tx = self.pool.begin().await.map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, false).await?;
        let value = header(&mut tx, id).await?;
        tx.commit().await.map_err(storage)?;
        Ok(value)
    }

    async fn directory(
        &self,
        caller: Identity,
        filter: ruphish_application::campaign::directory::Filter,
        after: ruphish_application::campaign::directory::Cursor,
        limit: i64,
    ) -> Result<ruphish_application::campaign::directory::Page, Error> {
        self.management_directory(caller, filter, after, limit)
            .await
    }
    async fn overview_filtered(
        &self,
        caller: Identity,
        after: i64,
        limit: i64,
        completed: Option<bool>,
    ) -> Result<CampaignOverview, Error> {
        let mut tx = crate::database::mysql::locks::snapshot(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, false).await?;
        let limit = limit.clamp(1, 200);
        let mut ids: Vec<i64> = sqlx::query_scalar(
            "SELECT id FROM campaigns WHERE id>? AND (?=0 OR (?=1 AND status='Completed') OR (?=2 AND (status IS NULL OR status<>'Completed'))) ORDER BY id LIMIT ?",
        )
        .bind(after)
        .bind(completed.map(|v|if v{1i32}else{2}).unwrap_or(0))
        .bind(completed.map(|v|if v{1i32}else{2}).unwrap_or(0))
        .bind(completed.map(|v|if v{1i32}else{2}).unwrap_or(0))
        .bind(limit + 1)
        .fetch_all(&mut *tx)
        .await
        .map_err(storage)?;
        let has_more = ids.len() > limit as usize;
        ids.truncate(limit as usize);
        let next_after = ids.last().copied().filter(|_| has_more);
        let mut result = Vec::new();
        for id in ids {
            result.push(header(&mut tx, id).await?);
        }
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(CampaignOverview {
            items: result,
            next_after,
        })
    }

    async fn prepare(&self, caller: Identity, input: &Create, now: i64) -> Result<Prepared, Error> {
        let mut tx = crate::database::mysql::locks::snapshot(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, true).await?;
        let value = prepare_authorized(&self.content_work, &mut tx, input, now).await?;
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(value)
    }
    async fn create(
        &self,
        caller: Identity,
        input: Create,
        now: i64,
    ) -> Result<ruphish_application::attribution::Saved<Campaign>, Error> {
        self.create_inner(caller, input, now, None).await
    }
    async fn get(&self, caller: Identity, id: i64) -> Result<Campaign, Error> {
        let mut tx = crate::database::mysql::locks::snapshot(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, false).await?;
        let v = load(&mut tx, id).await?;
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(v)
    }
    async fn list(&self, caller: Identity) -> Result<Vec<Campaign>, Error> {
        let mut tx = crate::database::mysql::locks::snapshot(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, false).await?;
        let weight: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(
            crate::campaigns::listing::QUERY.replace("AS BIGINT", "AS SIGNED"),
        ))
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
        crate::campaigns::listing::check(weight)?;
        let ids: Vec<i64> = sqlx::query_scalar("SELECT id FROM campaigns  ORDER BY id")
            .fetch_all(&mut *tx)
            .await
            .map_err(storage)?;
        let mut values = Vec::new();
        for id in ids {
            values.push(load_aggregate(&mut tx, id, false).await?);
        }
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(values)
    }
    async fn complete(&self, caller: Identity, id: i64, now: i64) -> Result<(), Error> {
        let mut tx = crate::database::mysql::locks::write(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, true).await?;
        sqlx::query("SELECT id FROM campaigns WHERE id=? FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage)?;
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM campaigns WHERE id=? )")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
        if !exists {
            return Err(Error::NotFound("Campaign"));
        }
        complete_transaction(&mut tx, id, now).await?;
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(())
    }
    async fn delete(&self, caller: Identity, id: i64) -> Result<(), Error> {
        let mut tx = crate::database::mysql::locks::write(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, true).await?;
        sqlx::query("SELECT id FROM campaigns WHERE id=? FOR UPDATE")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage)?;
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM campaigns WHERE id=? )")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
        if !exists {
            return Err(Error::NotFound("Campaign"));
        }
        crate::database::mysql::events::remove_campaign(&mut tx, id)
            .await
            .map_err(storage)?;
        crate::database::mysql::participants::remove_campaign(&mut tx, id)
            .await
            .map_err(storage)?;
        for sql in [
            "DELETE FROM ruphish_legacy_queue_issues WHERE mail_log_id IN (SELECT id FROM mail_logs WHERE campaign_id=?)",
            "DELETE FROM ruphish_delivery_attempt WHERE result_id IN (SELECT id FROM results WHERE campaign_id=?)",
            "DELETE FROM ruphish_delivery WHERE campaign_id=?",
            "DELETE FROM ruphish_campaign_domains WHERE campaign_id=?",
            "DELETE FROM ruphish_campaign_policy WHERE campaign_id=?",
            "DELETE FROM ruphish_campaign_groups WHERE campaign_id=?",
            "DELETE FROM results WHERE campaign_id=?",
            "DELETE FROM mail_logs WHERE campaign_id=?",
            "DELETE FROM campaigns WHERE id=?",
        ] {
            sqlx::query(sql)
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
        }
        // Idempotency tombstones intentionally survive deletion: replay cannot relaunch.
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(())
    }
    async fn deliveries_sorted(
        &self,
        caller: Identity,
        id: i64,
        after: i64,
        limit: i64,
        sorting: Option<
            ruphish_domain::pagination::SortedPage<ruphish_domain::pagination::DeliverySort>,
        >,
    ) -> Result<DeliveryView, Error> {
        let mut tx = crate::database::mysql::locks::snapshot(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, false).await?;
        let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM campaigns WHERE id=? )")
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(storage)?;
        if !exists {
            return Err(Error::NotFound("Campaign"));
        }
        let campaign = header(&mut tx, id).await?;
        let counts: Vec<(String, i64)> = sqlx::query_as(
            "SELECT state,count(*) FROM ruphish_delivery WHERE campaign_id=? GROUP BY state",
        )
        .bind(id)
        .fetch_all(&mut *tx)
        .await
        .map_err(storage)?;
        let counts = counts
            .into_iter()
            .map(|(state, count)| {
                Ok((
                    DeliveryState::from_stored(&state).ok_or(Error::Internal)?,
                    count,
                ))
            })
            .collect::<Result<_, Error>>()?;
        let limit = limit.clamp(1, 200);
        let mut rows = if let Some(order) = &sorting {
            let position = order.after.clone().unwrap_or_default();
            let tail = crate::campaigns::sort::tail(
                crate::campaigns::sort::delivery(order.sort),
                order.order,
                "mysql",
            )
            .replace("campaign_id", "campaign_id_key");
            let sql = crate::sql::placeholders(
                format!(
                    "{} {tail}",
                    r#"WITH data AS (SELECT d.*,r.r_id,r.email,1 AS kind,0 AS draft_id,d.result_id AS campaign_id_key,(SELECT count(*) FROM ruphish_delivery_attempt a WHERE a.result_id=d.result_id) AS attempt_count FROM ruphish_delivery d JOIN results r ON r.id=d.result_id WHERE d.campaign_id=?)"#
                ),
                false,
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(id)
                .bind(i32::from(order.after.is_some()))
                .bind(i32::from(position.present))
                .bind(&position.text)
                .bind(position.number)
                .bind(position.kind)
                .bind(position.draft)
                .bind(position.id)
                .bind(limit + 1)
                .fetch_all(&mut *tx)
                .await
                .map_err(storage)?
        } else {
            sqlx::query("SELECT d.*,r.r_id,r.email,(SELECT count(*) FROM ruphish_delivery_attempt a WHERE a.result_id=d.result_id) AS attempt_count FROM ruphish_delivery d JOIN results r ON r.id=d.result_id WHERE d.campaign_id=? AND d.result_id>? ORDER BY d.result_id LIMIT ?").bind(id).bind(after).bind(limit + 1).fetch_all(&mut *tx).await.map_err(storage)?
        };
        let next_cursor = if let Some(order) = &sorting {
            if rows.len() > limit as usize {
                let row = &rows[limit as usize - 1];
                let position = ruphish_domain::pagination::Position {
                    present: row.try_get::<i64, _>("sort_present").map_err(storage)? != 0,
                    text: row.try_get("sort_text").map_err(storage)?,
                    number: row.try_get("sort_number").map_err(storage)?,
                    kind: 1,
                    draft: 0,
                    id: row.try_get("result_id").map_err(storage)?,
                };
                Some(serde_json::to_string(&order.cursor(position)).map_err(|_| Error::Internal)?)
            } else {
                None
            }
        } else {
            None
        };
        let has_more = rows.len() > limit as usize;
        rows.truncate(limit as usize);
        let mut items = Vec::new();
        for row in rows {
            let result_id = row.try_get("result_id").map_err(storage)?;
            let mut attempts = Vec::new();
            for a in sqlx::query("SELECT * FROM ruphish_delivery_attempt WHERE result_id=? ORDER BY generation DESC LIMIT 100").bind(result_id).fetch_all(&mut *tx).await.map_err(storage)? {
                attempts.push(decode_attempt(a)?);
            }
            items.push(DeliveryItem {
                attempt_count: row.try_get("attempt_count").map_err(storage)?,
                id: result_id,
                rid: text(&row, "r_id")?,
                email: text(&row, "email")?,
                state: DeliveryState::from_stored(&text(&row, "state")?).ok_or(Error::Internal)?,
                due: row.try_get("due").map_err(storage)?,
                retries: row.try_get("retries").map_err(storage)?,
                generation: row.try_get("generation").map_err(storage)?,
                code: text(&row, "code")?,
                attempts,
            });
        }
        let mut activity = Vec::new();
        for e in
            sqlx::query("SELECT * FROM event_history WHERE campaign_id=? ORDER BY id DESC LIMIT 50")
                .bind(id)
                .fetch_all(&mut *tx)
                .await
                .map_err(storage)?
        {
            activity.push(Event {
                client: crate::participant_privacy::client(
                    e.try_get::<Option<String>, _>("client")
                        .map_err(storage)?
                        .as_deref(),
                )?,
                record: None,
                recipient_id: e.try_get("recipient_id").map_err(storage)?,
                id: e.try_get("id").map_err(storage)?,
                email: text(&e, "email")?,
                time: text(&e, "time")?,
                message: text(&e, "message")?,
                details: crate::participant_privacy::details(&text(&e, "details")?),
            });
        }
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(DeliveryView {
            next_cursor,
            next_after: items.last().map(|r| r.id).filter(|_| has_more),
            activity,
            campaign,
            counts,
            items,
        })
    }
    async fn recipient_history(
        &self,
        caller: Identity,
        campaign: i64,
        result: i64,
        before_attempt: Option<i64>,
        before_event: Option<i64>,
    ) -> Result<RecipientHistory, Error> {
        let mut tx = crate::database::mysql::locks::snapshot(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, false).await?;
        let email: String = sqlx::query_scalar("SELECT r.email FROM results r JOIN campaigns c ON c.id=r.campaign_id WHERE c.id=? AND r.id=?")
            .bind(campaign).bind(result).fetch_optional(&mut *tx).await.map_err(storage)?.ok_or(Error::NotFound("Recipient"))?;
        let mut rows = sqlx::query("SELECT * FROM ruphish_delivery_attempt WHERE result_id=? AND (? IS NULL OR generation<?) ORDER BY generation DESC LIMIT 101")
            .bind(result).bind(before_attempt).bind(before_attempt).fetch_all(&mut *tx).await.map_err(storage)?;
        let more_attempts = rows.len() > 100;
        rows.truncate(100);
        let mut attempts = Vec::new();
        for a in rows {
            attempts.push(decode_attempt(a)?);
        }
        let mut rows = sqlx::query("SELECT * FROM event_history WHERE campaign_id=? AND recipient_id=? AND (? IS NULL OR id<?) ORDER BY id DESC LIMIT 101")
            .bind(campaign).bind(result).bind(before_event).bind(before_event).fetch_all(&mut *tx).await.map_err(storage)?;
        let more_events = rows.len() > 100;
        rows.truncate(100);
        let mut events = Vec::new();
        for e in rows {
            let record = crate::database::mysql::event_edit::load(
                &mut tx,
                campaign,
                result,
                e.try_get("id").map_err(storage)?,
            )
            .await?;
            events.push(Event {
                client: crate::participant_privacy::client(
                    e.try_get::<Option<String>, _>("client")
                        .map_err(storage)?
                        .as_deref(),
                )?,
                record: Some(record.clone()),
                recipient_id: e.try_get("recipient_id").map_err(storage)?,
                id: e.try_get("id").map_err(storage)?,
                email: text(&e, "email")?,
                time: record.current.time.clone(),
                message: record.current.kind.label().to_owned(),
                details: crate::participant_privacy::details(&text(&e, "details")?),
            });
        }
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(RecipientHistory {
            result_id: result,
            email,
            next_attempt: attempts
                .last()
                .map(|a| a.generation)
                .filter(|_| more_attempts),
            next_event: events.last().map(|e| e.id).filter(|_| more_events),
            attempts,
            events,
        })
    }
    async fn resolve(
        &self,
        caller: Identity,
        campaign: i64,
        result: i64,
        generation: i64,
        action: &str,
        now: i64,
    ) -> Result<(), Error> {
        let mut tx = crate::database::mysql::locks::write(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, true).await?;
        sqlx::query("SELECT id FROM campaigns WHERE id=?  FOR UPDATE")
            .bind(campaign)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage)?;
        let row=sqlx::query("SELECT d.state,d.generation,c.smtp_id FROM ruphish_delivery d JOIN campaigns c ON c.id=d.campaign_id WHERE d.result_id=? AND d.campaign_id=?  AND c.status!='Completed'").bind(result).bind(campaign).fetch_optional(&mut *tx).await.map_err(storage)?.ok_or(Error::NotFound("Delivery"))?;
        if row.try_get::<i64, _>("generation").map_err(storage)? != generation {
            return Err(Error::Changed);
        }
        let state = DeliveryState::from_stored(&text(&row, "state")?).ok_or(Error::Internal)?;
        let target =
            resolve_delivery(state, action).map_err(|error| Error::Invalid(error.to_string()))?;
        sqlx::query("UPDATE ruphish_delivery SET state=?,generation=generation+1,lease_until=0,due=?,retries=0,code='' WHERE result_id=?").bind(target.as_str()).bind(now).bind(result).execute(&mut *tx).await.map_err(storage)?;
        sqlx::query("DELETE FROM ruphish_profile_cooldown WHERE profile_id=?")
            .bind(row.try_get::<i64, _>("smtp_id").map_err(storage)?)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        let time = stamp(now)?;
        let subject = crate::database::mysql::participants::subject(
            &mut tx,
            ruphish_domain::reporting::CampaignId::new(campaign),
            ruphish_domain::reporting::RecipientId::new(result),
        )
        .await
        .map_err(storage)?;
        let event = |kind| {
            NewEvent::reconciliation(subject, &time, kind, action, caller.id).ok_or(Error::Internal)
        };
        if target == DeliveryState::Accepted {
            let sent: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM event_history WHERE campaign_id=? AND recipient_id=? AND message='Email Sent')")
                .bind(campaign).bind(result).fetch_one(&mut *tx).await.map_err(storage)?;
            if !sent {
                events::record(&mut tx, &event(EventKind::EmailSent)?)
                    .await
                    .map_err(storage)?;
            }
        }
        events::record(&mut tx, &event(EventKind::DeliveryReconciled)?)
            .await
            .map_err(storage)?;
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(())
    }
}

fn decode_attempt(a: MySqlRow) -> Result<Attempt, Error> {
    Ok(Attempt {
        generation: a.try_get("generation").map_err(storage)?,
        started: a.try_get("started").map_err(storage)?,
        finished: a.try_get("finished").map_err(storage)?,
        state: AttemptState::from_stored(&text(&a, "state")?).ok_or(Error::Internal)?,
        stage: text(&a, "stage")?,
        smtp_code: a.try_get("smtp_code").map_err(storage)?,
        message_id: text(&a, "message_id")?,
    })
}

impl Campaigns {
    async fn create_inner(
        &self,
        caller: Identity,
        mut input: Create,
        now: i64,
        draft: Option<(i64, i64)>,
    ) -> Result<ruphish_application::attribution::Saved<Campaign>, Error> {
        let mut tx = crate::database::mysql::locks::write(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, true).await?;
        if draft.is_some() {
            input.idempotency = None;
        }
        if let Some((id, revision)) = draft {
            let saved = drafts::launching(&mut tx, id).await?;
            if let Some(campaign_id) = saved.campaign_id {
                let record = load(&mut tx, campaign_id).await?;
                return crate::database::mysql::attribution::saved(&mut tx, record).await;
            }
            ruphish_application::campaign::drafts::validate_launch(&saved, revision, &input, now)?;
        }
        if let Some(request) = &input.idempotency
            && let Some(id) =
                idempotency::lookup(&mut tx, caller.id, Operation::Campaign, request).await?
        {
            let record = load(&mut tx, id).await?;
            return crate::database::mysql::attribution::saved(&mut tx, record).await;
        }
        let p = prepare_authorized(&self.content_work, &mut tx, &input, now).await?;
        let created = stamp(now)?;
        let launch = stamp(p.launch)?;
        let end = input.send_by.map(stamp).transpose()?.unwrap_or(ZERO.into());
        let status = if p.launch <= now {
            "In progress"
        } else {
            "Queued"
        };
        let id=sqlx::query("INSERT INTO campaigns(user_id,name,created_date,launch_date,send_by_date,completed_date,template_id,page_id,status,smtp_id,url) VALUES(?,?,?,?,?,?,?,?,?,?,?)").bind(caller.id).bind(&input.name).bind(&created).bind(&launch).bind(end).bind(ZERO).bind(p.template.id).bind(p.page.id).bind(status).bind(p.profile.id).bind(&input.url).execute(&mut *tx).await.map_err(storage)?.insert_id().map_err(storage)?;
        crate::database::mysql::attribution::edit(&mut tx, "campaigns", id, caller.id, &created)
            .await?;
        let frozen = crate::campaigns::snapshot::Snapshot::capture(
            &p.template,
            &p.page,
            &p.profile,
            p.learning.as_ref(),
        )?;
        let learning_public_id = p.learning.as_ref().map(|_| random()).transpose()?;
        sqlx::query("UPDATE campaigns SET frozen_content=?,learning_public_id=? WHERE id=?")
            .bind(frozen.encode()?)
            .bind(learning_public_id)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        sqlx::query("INSERT INTO ruphish_campaign_domains VALUES(?,?)")
            .bind(id)
            .bind(p.domain_id)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        sqlx::query("INSERT INTO ruphish_campaign_policy(campaign_id,redirect_url,learning_page_id,track_opens,reporting_mode) VALUES(?,?,?,?,?)")
            .bind(id)
            .bind(&p.policy.redirect_url)
            .bind(p.policy.learning_page_id)
            .bind(p.policy.track_opens)
            .bind(input.reporting.as_str())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        events::record(
            &mut tx,
            &NewEvent::campaign_created(ruphish_domain::reporting::CampaignId::new(id), &created),
        )
        .await
        .map_err(storage)?;
        let mut audience = Vec::with_capacity(p.recipients.len());
        for (index, r) in p.recipients.iter().enumerate() {
            let due = send_date(p.launch, input.send_by, index, p.recipients.len())
                .ok_or_else(|| Error::Invalid("Campaign schedule overflow".into()))?;
            let rid = loop {
                let candidate = random()?;
                let exists:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM results WHERE r_id=? UNION ALL SELECT 1 FROM email_requests WHERE r_id=?)").bind(&candidate).bind(&candidate).fetch_one(&mut *tx).await.map_err(storage)?;
                if !exists {
                    break candidate;
                }
            };
            let result=sqlx::query("INSERT INTO results(campaign_id,user_id,r_id,email,first_name,last_name,position) VALUES(?,?,?,?,?,?,?)").bind(id).bind(caller.id).bind(rid).bind(&r.email).bind(&r.first_name).bind(&r.last_name).bind(&r.position).execute(&mut *tx).await.map_err(storage)?.insert_id().map_err(storage)?;
            sqlx::query("INSERT INTO ruphish_delivery(result_id,campaign_id,state,due) VALUES(?,?,'ready',?)").bind(result).bind(id).bind(due).execute(&mut *tx).await.map_err(storage)?;
            audience.push(ruphish_domain::reporting::RecipientId::new(result));
        }
        // Reporting identities exist before any send or observation can reference them.
        crate::database::mysql::participants::allocate(
            &mut tx,
            ruphish_domain::reporting::CampaignId::new(id),
            &audience,
        )
        .await?;
        if let Some(request) = &input.idempotency {
            idempotency::remember(&mut tx, caller.id, Operation::Campaign, request, id).await?;
        }
        for (index, g) in p.groups.iter().enumerate() {
            sqlx::query("INSERT INTO ruphish_campaign_groups VALUES(?,?,?)")
                .bind(id)
                .bind(index as i64)
                .bind(g.id)
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
        }
        if let Some((draft_id, _)) = draft {
            sqlx::query("UPDATE ruphish_campaign_drafts SET campaign_id=?,revision=revision+1,modified=? WHERE id=? ").bind(id).bind(now).bind(draft_id).execute(&mut *tx).await.map_err(storage)?;
            sqlx::query("UPDATE ruphish_campaign_drafts SET edited_by=?,edited_at=? WHERE id=?")
                .bind(caller.id)
                .bind(&created)
                .bind(draft_id)
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
        }
        let campaign = load(&mut tx, id).await?;
        let campaign = crate::database::mysql::attribution::saved(&mut tx, campaign).await?;
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(campaign)
    }
}

/// Shared completion transition for campaign and installation-wide actions.
pub(super) async fn complete_transaction(
    c: &mut MySqlConnection,
    id: i64,
    now: i64,
) -> Result<(), Error> {
    sqlx::query("UPDATE campaigns SET status='Completed',completed_date=? WHERE id=? AND (status IS NULL OR status!='Completed')").bind(stamp(now)?).bind(id).execute(&mut *c).await.map_err(storage)?;
    sqlx::query("UPDATE ruphish_delivery_attempt SET state='cancelled',finished=? WHERE state='preparing' AND result_id IN (SELECT result_id FROM ruphish_delivery WHERE campaign_id=? AND state='preparing')").bind(now).bind(id).execute(&mut *c).await.map_err(storage)?;
    sqlx::query("UPDATE ruphish_delivery SET state='cancelled',generation=generation+1,lease_until=0 WHERE campaign_id=? AND state IN ('ready','retry','preparing','blocked')").bind(id).execute(&mut *c).await.map_err(storage)?;
    sqlx::query("DELETE FROM mail_logs WHERE campaign_id=?")
        .bind(id)
        .execute(&mut *c)
        .await
        .map_err(storage)?;
    Ok(())
}

/// Preserve the content available at conversion; upstream did not retain launch-time copies.
pub(super) async fn freeze_imported(c: &mut MySqlConnection) -> Result<(), Error> {
    let rows = sqlx::query("SELECT id,user_id,template_id,page_id,smtp_id FROM campaigns WHERE frozen_content IS NULL ORDER BY id").fetch_all(&mut *c).await.map_err(storage)?;
    for row in rows {
        let mut resources = Vec::new();
        for (kind, field) in [
            (Kind::Template, "template_id"),
            (Kind::Page, "page_id"),
            (Kind::Profile, "smtp_id"),
        ] {
            resources.push(
                missing_resource(
                    c,
                    kind,
                    row.try_get::<Option<i64>, _>(field)
                        .map_err(storage)?
                        .unwrap_or(0),
                )
                .await?,
            );
        }
        let frozen = crate::campaigns::snapshot::Snapshot::capture(
            &resources[0],
            &resources[1],
            &resources[2],
            None,
        )?;
        sqlx::query("UPDATE campaigns SET frozen_content=? WHERE id=? AND frozen_content IS NULL")
            .bind(frozen.encode()?)
            .bind(row.try_get::<i64, _>("id").map_err(storage)?)
            .execute(&mut *c)
            .await
            .map_err(storage)?;
    }
    Ok(())
}
