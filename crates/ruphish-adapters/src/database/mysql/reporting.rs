//! Observed-event analysis with a separate cumulative progression summary.
use crate::reporting::{MAX_EXPORT_BYTES, MAX_EXPORT_ROWS, METRIC_LABELS};
use ruphish_application::{auth::Identity, reporting::*, resources::Error};
use sqlx::{MySqlPool, Row};

/// Authorized reporting snapshot reads using the startup pool.
pub struct Reports {
    pool: MySqlPool,
}
impl Reports {
    /// Compose reporting over the existing database.
    pub fn new(pool: MySqlPool) -> Self {
        Self { pool }
    }
}
fn storage(error: sqlx::Error) -> Error {
    crate::database::mysql::resource_error(error)
}
// The reported audience and its events, by reporting mode. Both expose the row key as `id` and
// the event's owner as `subject`, so the shared selection below never sees identity. The
// pseudonymous sources read participants and stored events only; the recipient association is
// followed solely to the delivery row, never to the audience identity.
const PARAMETERS: &str = r#"WITH parameters AS (SELECT ? AS campaign, ? AS since, ? AS until_time, ? AS recipient, CAST(? AS CHAR CHARACTER SET utf8mb4) COLLATE utf8mb4_0900_bin AS event_kind, CAST(? AS CHAR CHARACTER SET utf8mb4) COLLATE utf8mb4_0900_bin AS search, CAST(? AS CHAR CHARACTER SET utf8mb4) COLLATE utf8mb4_0900_bin AS source_filter, CAST(? AS JSON) AS ids)"#;
const IDENTIFIED: &str = r#", audience AS (
 SELECT r.*,d.state AS delivery,d.due FROM results r LEFT JOIN ruphish_delivery d ON d.result_id=r.id
 WHERE r.campaign_id=(SELECT campaign FROM parameters) AND ((SELECT recipient FROM parameters) IS NULL OR r.id=(SELECT recipient FROM parameters)) AND ((SELECT search FROM parameters)='' OR instr(lower(CONCAT(r.email,' ',COALESCE(r.first_name,''),' ',COALESCE(r.last_name,''))),lower((SELECT search FROM parameters)))>0)
 AND (JSON_LENGTH((SELECT ids FROM parameters))=0 OR r.id IN (SELECT selected_ids.value FROM parameters p JOIN JSON_TABLE(p.ids,'$[*]' COLUMNS(value BIGINT PATH '$')) selected_ids ON TRUE))
), eligible AS (
 SELECT e.*,e.recipient_id AS subject FROM event_history e
 LEFT JOIN audience a ON a.id=e.recipient_id
 WHERE e.campaign_id=(SELECT campaign FROM parameters) AND ((SELECT since FROM parameters) IS NULL OR __EVENT_SECOND__>=(SELECT since FROM parameters)) AND ((SELECT until_time FROM parameters) IS NULL OR __EVENT_SECOND__<(SELECT until_time FROM parameters))
 AND ((SELECT source_filter FROM parameters)='' OR e.source=(SELECT source_filter FROM parameters))
 AND (((SELECT recipient FROM parameters) IS NULL AND (SELECT search FROM parameters)='' AND JSON_LENGTH((SELECT ids FROM parameters))=0) OR a.id IS NOT NULL)
)"#;
const PSEUDONYMOUS: &str = r#", audience AS (
 SELECT * FROM (
  SELECT p.id,p.reference,CAST(row_number() OVER (ORDER BY p.id) AS SIGNED) AS participant_number,d.state AS delivery,d.due
  FROM ruphish_participants p JOIN ruphish_participant_recipients l ON l.participant_id=p.id
  LEFT JOIN ruphish_delivery d ON d.result_id=l.result_id
  WHERE p.campaign_id=(SELECT campaign FROM parameters)
 ) p
 WHERE ((SELECT recipient FROM parameters) IS NULL OR p.id=(SELECT recipient FROM parameters)) AND ((SELECT search FROM parameters)='' OR instr(lower(CONCAT(p.reference,' participant-',p.participant_number)),lower((SELECT search FROM parameters)))>0)
 AND (JSON_LENGTH((SELECT ids FROM parameters))=0 OR p.id IN (SELECT selected_ids.value FROM parameters q JOIN JSON_TABLE(q.ids,'$[*]' COLUMNS(value BIGINT PATH '$')) selected_ids ON TRUE))
), eligible AS (
 SELECT e.id,e.campaign_id,e.time,__MESSAGE__ AS message,e.metadata AS details,e.participant_id AS subject,e.source,e.edited,a.reference,a.participant_number
 FROM events e
 LEFT JOIN audience a ON a.id=e.participant_id
 WHERE e.campaign_id=(SELECT campaign FROM parameters) AND ((SELECT since FROM parameters) IS NULL OR __EVENT_SECOND__>=(SELECT since FROM parameters)) AND ((SELECT until_time FROM parameters) IS NULL OR __EVENT_SECOND__<(SELECT until_time FROM parameters))
 AND ((SELECT source_filter FROM parameters)='' OR e.source=(SELECT source_filter FROM parameters))
 AND (((SELECT recipient FROM parameters) IS NULL AND (SELECT search FROM parameters)='' AND JSON_LENGTH((SELECT ids FROM parameters))=0) OR a.id IS NOT NULL)
)"#;
// Qualify rows by event kind within the time/source scope, then retain all eligible event kinds
// for that selection. Without an event filter, preserve unattributed history and rows without
// observations.
const SELECTION: &str = r#"
, selected AS (SELECT * FROM audience a WHERE ((SELECT event_kind FROM parameters)='[]' AND (SELECT source_filter FROM parameters)='') OR EXISTS(SELECT 1 FROM eligible e WHERE e.subject=a.id AND ((SELECT event_kind FROM parameters)='[]' OR e.message IN (SELECT selected_events.value FROM parameters p JOIN JSON_TABLE(p.event_kind,'$[*]' COLUMNS(value VARCHAR(64) PATH '$')) selected_events ON TRUE))))
, observed AS (SELECT e.* FROM eligible e WHERE (SELECT event_kind FROM parameters)='[]' OR EXISTS(SELECT 1 FROM selected s WHERE s.id=e.subject))
"#;
/// A participant's reference and label as an export writes them; empty for campaign-wide events.
const PSEUDONYM_TEXT: &str =
    "COALESCE(CONCAT(reference,'participant-',participant_number,'@pseudonymous.invalid'),'')";
const COUNTS: &str = r#"
    CAST(sum(CASE WHEN e.message='Email Sent' THEN 1 ELSE 0 END) AS SIGNED) AS accepted,
    CAST(sum(CASE WHEN e.message='Email Opened' THEN 1 ELSE 0 END) AS SIGNED) AS opened,
    CAST(sum(CASE WHEN e.message='Clicked Link' THEN 1 ELSE 0 END) AS SIGNED) AS clicked,
    CAST(sum(CASE WHEN e.message='Submitted Data' THEN 1 ELSE 0 END) AS SIGNED) AS submitted,
    CAST(sum(CASE WHEN e.message='Email Reported' THEN 1 ELSE 0 END) AS SIGNED) AS reports
"#;

/// The selected rows' internal keys: recipient rows of an identified campaign, participants of a
/// pseudonymous one. Every selector must belong to the campaign.
async fn selection(
    tx: &mut sqlx::MySqlConnection,
    id: i64,
    mode: Mode,
    f: &Filter,
) -> Result<(Option<i64>, String), Error> {
    match mode {
        Mode::Identified => {
            if let Some(recipient) = f.recipient {
                let exists: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM results WHERE id=? AND campaign_id=?)",
                )
                .bind(recipient)
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(storage)?;
                if !exists {
                    return Err(Error::NotFound("Recipient"));
                }
            }
            let many = serde_json::to_string(&f.recipients).map_err(|_| Error::Internal)?;
            let missing: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM JSON_TABLE(CAST(? AS JSON),'$[*]' COLUMNS(value BIGINT PATH '$')) s WHERE NOT EXISTS(SELECT 1 FROM results r WHERE r.id=s.value AND r.campaign_id=?))")
                .bind(&many).bind(id).fetch_one(&mut *tx).await.map_err(storage)?;
            if missing {
                return Err(Error::NotFound("Recipient"));
            }
            Ok((f.recipient, many))
        }
        Mode::Pseudonymous => {
            let mut keys = Vec::with_capacity(f.participants.len() + 1);
            for reference in f.participant.iter().chain(&f.participants) {
                let key: Option<i64> = sqlx::query_scalar(
                    "SELECT id FROM ruphish_participants WHERE campaign_id=? AND reference=?",
                )
                .bind(id)
                .bind(reference.as_str())
                .fetch_optional(&mut *tx)
                .await
                .map_err(storage)?;
                keys.push(key.ok_or(Error::NotFound("Participant"))?);
            }
            let single = f.participant.as_ref().and(keys.first().copied());
            let many = keys.split_off(usize::from(single.is_some()));
            Ok((
                single,
                serde_json::to_string(&many).map_err(|_| Error::Internal)?,
            ))
        }
    }
}
#[async_trait::async_trait]
impl Snapshots for Reports {
    async fn snapshot(
        &self,
        caller: Identity,
        id: i64,
        f: &Filter,
        export: bool,
    ) -> Result<Analysis, Error> {
        f.validate()?;
        let mut tx = crate::database::mysql::locks::snapshot(&self.pool)
            .await
            .map_err(storage)?;
        crate::database::mysql::resources::authorize(&mut tx, caller, false).await?;
        let campaign = sqlx::query("SELECT name,status,created_date,COALESCE((SELECT track_opens FROM ruphish_campaign_policy WHERE campaign_id=campaigns.id),1) AS track_opens,(SELECT reporting_mode FROM ruphish_campaign_policy WHERE campaign_id=campaigns.id) AS reporting_mode FROM campaigns WHERE id=? ")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(storage)?
            .ok_or(Error::NotFound("Campaign"))?;
        let mode = crate::reporting::mode(campaign.try_get("reporting_mode").map_err(storage)?)?;
        f.validate_for(mode)?;
        let (single, selected_ids) = selection(&mut tx, id, mode, f).await?;
        let audience: i64 = sqlx::query_scalar(match mode {
            Mode::Identified => "SELECT count(*) FROM results WHERE campaign_id=?",
            Mode::Pseudonymous => "SELECT count(*) FROM ruphish_participants WHERE campaign_id=?",
        })
        .bind(id)
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
        let event_kinds =
            serde_json::to_string(&f.event.iter().map(|kind| kind.label()).collect::<Vec<_>>())
                .map_err(|_| Error::Internal)?;
        // Reuse the canonical offset-aware timestamp normalization used by sorting.
        let second = |column| {
            format!(
                "TIMESTAMPDIFF(SECOND,'1970-01-01 00:00:00',CAST(REPLACE(LEFT(({}),19),'T',' ') AS DATETIME))",
                crate::campaigns::sort::timestamp_key(column, "mysql")
            )
        };
        let sources = match mode {
            Mode::Identified => IDENTIFIED.to_owned(),
            Mode::Pseudonymous => {
                PSEUDONYMOUS.replace("__MESSAGE__", &crate::reporting::event_message())
            }
        };
        let cte = format!("{PARAMETERS}{sources}{SELECTION}")
            .replace("__EVENT_SECOND__", &second("e.time"));
        let observed_second = second("time");
        macro_rules! query {
            ($tail:expr) => {
                sqlx::query(sqlx::AssertSqlSafe(
                    format!("{cte} {}", $tail).replace("__SECOND__", &observed_second),
                ))
                .bind(id)
                .bind(f.from)
                .bind(f.until)
                .bind(single)
                .bind(&event_kinds)
                .bind(&f.search)
                .bind(
                    f.source
                        .map(ruphish_domain::reporting::Source::as_str)
                        .unwrap_or_default(),
                )
                .bind(&selected_ids)
            };
        }
        let metrics = query!(
            r#"
                SELECT message,count(*) AS total,count(DISTINCT subject) AS unique_count, min(__SECOND__) AS first_observed, max(__SECOND__) AS last_observed
                FROM observed
                GROUP BY message
            "#
        )
        .fetch_all(&mut *tx)
        .await
        .map_err(storage)?;
        let mut first_observed = [None; 5];
        let mut last_observed = [None; 5];
        let mut unique = [0; 5];
        let mut totals = [0; 5];
        for r in metrics {
            let kind: String = r.try_get("message").map_err(storage)?;
            if let Some(i) = METRIC_LABELS.iter().position(|s| *s == kind) {
                first_observed[i] = r.try_get("first_observed").map_err(storage)?;
                last_observed[i] = r.try_get("last_observed").map_err(storage)?;
                unique[i] = r.try_get("unique_count").map_err(storage)?;
                totals[i] = r.try_get("total").map_err(storage)?;
            }
        }
        let flags = crate::database::mysql::engagement::FLAGS;
        let groups = crate::database::mysql::engagement::GROUPS;
        let evidence = query!(format!(
            ", outcomes AS (SELECT e.subject,{flags} FROM observed e WHERE e.subject IS NOT NULL GROUP BY e.subject) {groups}"
        ))
        .fetch_all(&mut *tx)
        .await
        .map_err(storage)?;
        let progression =
            crate::database::mysql::engagement::summarize(evidence).map_err(storage)?;
        let counts = query!(
            r#"
                SELECT (SELECT count(*)
                FROM observed) AS events,(SELECT count(*)
                FROM selected) AS recipients, (SELECT min(__SECOND__)
                FROM observed) AS first,(SELECT max(__SECOND__)
                FROM observed) AS last
            "#
        )
        .fetch_one(&mut *tx)
        .await
        .map_err(storage)?;
        let event_total: i64 = counts.try_get("events").map_err(storage)?;
        let recipient_total: i64 = counts.try_get("recipients").map_err(storage)?;
        if export
            && (event_total > MAX_EXPORT_ROWS as i64 || recipient_total > MAX_EXPORT_ROWS as i64)
        {
            return Err(Error::Invalid("export_too_large: narrow the time range or recipient filter (100000 rows per sheet maximum)".into()));
        }
        if export {
            // The text that names a row's subject in an event and in a recipient row.
            let (subject, row) = match mode {
                Mode::Identified => (
                    "COALESCE(email,'')",
                    "COALESCE(email,''),COALESCE(first_name,''),COALESCE(last_name,''),COALESCE(position,'')",
                ),
                Mode::Pseudonymous => (PSEUDONYM_TEXT, PSEUDONYM_TEXT),
            };
            // Each recipient row also carries its two derived 20-byte timestamps.
            let size = query!(format!(r#"
                    SELECT COALESCE((SELECT CAST(sum(length(CONCAT({subject},COALESCE(time,''),COALESCE(message,''),COALESCE(details,'')))) AS SIGNED)
                    FROM observed),0) + COALESCE((SELECT CAST(sum(length(CONCAT({row}))+40) AS SIGNED)
                    FROM selected),0) AS bytes
                "#))
                .fetch_one(&mut *tx).await.map_err(storage)?.try_get::<i64,_>("bytes").map_err(storage)?;
            if size > MAX_EXPORT_BYTES {
                return Err(Error::Invalid(
                    "export_too_large: narrow the filters (32 MiB input limit)".into(),
                ));
            }
        }
        let limit = if export { MAX_EXPORT_ROWS } else { f.limit };
        let offset = if export { 0 } else { f.offset };
        let event_order = crate::reporting::event_order(f, "mysql");
        let event_rows = query!(format!(
            r#"
                SELECT *
                FROM observed
                ORDER BY {event_order} LIMIT {limit} OFFSET {offset}
            "#
        ))
        .fetch_all(&mut *tx)
        .await
        .map_err(storage)?;
        let recipient_order = crate::reporting::recipient_order(f, mode, "mysql");
        let created = crate::reporting::created_second(
            campaign
                .try_get::<Option<String>, _>("created_date")
                .map_err(storage)?,
        );
        let rows = match mode {
            Mode::Identified => {
                let recipient_rows = query!(format!(r#"
                SELECT recipient_rows.*,(SELECT CAST(max(__SECOND__) AS SIGNED) FROM event_history WHERE recipient_id=recipient_rows.id) AS latest FROM (
                SELECT a.id,a.email,CONCAT(COALESCE(a.first_name,''),' ',COALESCE(a.last_name,'')) AS name,
                    a.delivery,
                    COALESCE(a.first_name,'') AS first_name,COALESCE(a.last_name,'') AS last_name,
                    COALESCE(a.position,'') AS position,a.due,{COUNTS}
                FROM selected a
                LEFT JOIN observed e ON e.subject=a.id
                GROUP BY a.id,a.email,a.first_name,a.last_name,a.delivery,a.position,a.due
                ) recipient_rows ORDER BY {recipient_order} LIMIT {limit} OFFSET {offset}
            "#)).fetch_all(&mut *tx).await.map_err(storage)?;
                Rows::Identified {
                    recipients: recipient_rows
                        .iter()
                        .map(|row| crate::reporting::recipient(row, created, storage))
                        .collect::<Result<_, _>>()?,
                    events: event_rows
                        .iter()
                        .map(|row| {
                            let subject = crate::reporting::addressed(row, storage)?;
                            crate::reporting::event(row, subject, storage)
                        })
                        .collect::<Result<_, _>>()?,
                }
            }
            Mode::Pseudonymous => {
                let participant_rows = query!(format!(r#"
                SELECT participant_rows.*,(SELECT CAST(max(__SECOND__) AS SIGNED) FROM events WHERE participant_id=participant_rows.id) AS latest FROM (
                SELECT a.id,a.reference,a.participant_number,a.delivery,a.due,{COUNTS}
                FROM selected a
                LEFT JOIN observed e ON e.subject=a.id
                GROUP BY a.id,a.reference,a.participant_number,a.delivery,a.due
                ) participant_rows ORDER BY {recipient_order} LIMIT {limit} OFFSET {offset}
            "#)).fetch_all(&mut *tx).await.map_err(storage)?;
                Rows::Pseudonymous {
                    participants: participant_rows
                        .iter()
                        .map(|row| crate::reporting::participant(row, created, storage))
                        .collect::<Result<_, _>>()?,
                    events: event_rows
                        .iter()
                        .map(|row| {
                            let subject = crate::reporting::pseudonym(row, storage)?;
                            crate::reporting::event(row, subject, storage)
                        })
                        .collect::<Result<_, _>>()?,
                }
            }
        };
        let first = counts
            .try_get::<Option<i64>, _>("first")
            .map_err(storage)?
            .unwrap_or(0);
        let last = counts
            .try_get::<Option<i64>, _>("last")
            .map_err(storage)?
            .unwrap_or(first);
        let width = (((last - first).max(0) / 100 + 60) / 60).max(1) * 60;
        let bucket_rows = query!(format!(
            r#"
                SELECT (__SECOND__ DIV {width})*{width} AS bucket,message,count(*) AS total
                FROM observed
                WHERE __SECOND__ IS NOT NULL
                GROUP BY bucket,message
                ORDER BY bucket
            "#
        ))
        .fetch_all(&mut *tx)
        .await
        .map_err(storage)?;
        let mut buckets = std::collections::BTreeMap::<i64, [i64; 5]>::new();
        for r in bucket_rows {
            let kind: String = r.try_get("message").map_err(storage)?;
            if let Some(i) = METRIC_LABELS.iter().position(|s| *s == kind) {
                buckets
                    .entry(r.try_get("bucket").map_err(storage)?)
                    .or_default()[i] = r.try_get("total").map_err(storage)?;
            }
        }
        // Fill quiet intervals inside the observed range. Lines must return to zero
        // rather than connecting distant observations across unrecorded activity.
        if let (Some(start), Some(end)) = (
            buckets.keys().next().copied(),
            buckets.keys().next_back().copied(),
        ) {
            let mut time = start;
            while time <= end {
                buckets.entry(time).or_default();
                time += width;
            }
        }
        // Deduplicate within the filtered snapshot before pagination or time bucketing.
        let participant_rows = query!(format!(
            r#"
            , first_actions AS (
                SELECT subject,message,min(__SECOND__) AS first_time FROM observed
                WHERE subject IS NOT NULL AND __SECOND__ IS NOT NULL
                GROUP BY subject,message
            )
            SELECT (first_time DIV {width})*{width} AS bucket,message,count(*) AS total
            FROM first_actions GROUP BY bucket,message ORDER BY bucket
        "#
        ))
        .fetch_all(&mut *tx)
        .await
        .map_err(storage)?;
        let mut participant_increments = std::collections::BTreeMap::<i64, [i64; 5]>::new();
        for row in participant_rows {
            let kind: String = row.try_get("message").map_err(storage)?;
            if let Some(i) = METRIC_LABELS.iter().position(|s| *s == kind) {
                participant_increments
                    .entry(row.try_get("bucket").map_err(storage)?)
                    .or_default()[i] = row.try_get("total").map_err(storage)?;
            }
        }
        let participant_buckets =
            crate::reporting::participant_buckets(participant_increments, last, width);
        let result = Analysis {
            track_opens: campaign.try_get("track_opens").map_err(storage)?,
            participant_buckets,
            first_observed,
            last_observed,
            id,
            name: campaign.try_get("name").map_err(storage)?,
            status: ruphish_domain::campaign::CampaignStatus::from_stored(
                &campaign.try_get::<String, _>("status").map_err(storage)?,
            )
            .ok_or(Error::Internal)?,
            as_of: ruphish_application::datetime::now().as_second(),
            audience,
            unique,
            progression: progression.counts,
            totals,
            event_total,
            recipient_total,
            rows,
            buckets: buckets
                .into_iter()
                .map(|(time, counts)| Bucket { time, counts })
                .collect(),
            bucket_seconds: width,
        };
        tx.commit()
            .await
            .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))?;
        Ok(result)
    }
}
