//! Shared export orchestration over authorized provider snapshots.

pub(crate) mod exports;

use ruphish_application::{auth::Identity, reporting::*, resources::Error};
use std::sync::Arc;
// Array positions are shared by raw totals, distinct observations and export projections.
pub(crate) const METRIC_LABELS: [&str; 5] = [
    Kind::EmailSent.label(),
    Kind::EmailOpened.label(),
    Kind::LinkClicked.label(),
    Kind::FormSubmitted.label(),
    Kind::EmailReported.label(),
];
pub(crate) const MAX_EXPORT_ROWS: usize = 100_000;
pub(crate) const MAX_EXPORT_BYTES: i64 = 32 * 1024 * 1024;

pub(crate) struct Reporting {
    store: Arc<dyn Snapshots>,
    exports: Arc<tokio::sync::Semaphore>,
}
impl Reporting {
    pub(crate) fn new(store: Arc<dyn Snapshots>) -> Self {
        Self {
            store,
            exports: Arc::new(tokio::sync::Semaphore::new(2)),
        }
    }
}
#[async_trait::async_trait]
impl Repository for Reporting {
    async fn analysis(&self, caller: Identity, id: i64, filter: Filter) -> Result<Analysis, Error> {
        self.store.snapshot(caller, id, &filter, false).await
    }
    async fn export(
        &self,
        caller: Identity,
        id: i64,
        filter: Filter,
        format: &str,
        scope: &str,
    ) -> Result<Download, Error> {
        if !["csv", "xlsx"].contains(&format)
            || !["events", "recipients", "all"].contains(&scope)
            || format == "csv" && scope == "all"
        {
            return Err(Error::Invalid("export_invalid_format_or_scope".into()));
        }
        let permit = self
            .exports
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Invalid("export_busy".into()))?;
        let snapshot = self.store.snapshot(caller, id, &filter, true).await?;
        let format = format.to_owned();
        let scope = scope.to_owned();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            crate::reporting::exports::generate(snapshot, &filter, &format, &scope)
        })
        .await
        .map_err(|_| Error::Internal)?
    }
}

/// Event kind labels from stored identifiers for an `events` row aliased `e`, generated from the
/// domain's kinds so pseudonymous reports read events without the identity-resolving
/// `event_history` view. Unknown imported kinds keep their stored name, as in that view.
pub(crate) fn event_message() -> String {
    let mut sql = String::from("CASE e.kind");
    for kind in Kind::ALL {
        sql.push_str(&format!(" WHEN '{}' THEN '{}'", kind.key(), kind.label()));
    }
    sql.push_str(" ELSE e.kind END");
    sql
}

/// Pseudonymous downloads wait for exports that apply the reporting contract (#136); until
/// then they fail explicitly instead of producing identified files.
pub(crate) fn exportable(mode: Mode, export: bool) -> Result<(), Error> {
    if export && mode == Mode::Pseudonymous {
        return Err(Error::Invalid("export_pseudonymous_unavailable".into()));
    }
    Ok(())
}

/// The campaign's reporting mode, as stored; a campaign without recorded policy is identified.
pub(crate) fn mode(stored: Option<String>) -> Result<Mode, Error> {
    stored.map_or(Ok(Mode::Identified), |stored| {
        Mode::from_stored(&stored).ok_or(Error::Internal)
    })
}

/// Only typed, closed SQL fragments reach ORDER BY; user strings never do. The filter was
/// validated for `mode`, so identity columns always exist in the rows being ordered.
pub(crate) fn recipient_order(filter: &Filter, mode: Mode, provider: &str) -> String {
    use ruphish_domain::reporting::{RecipientSort as S, SortDirection};
    let (column, text) = match filter.sort_for(mode) {
        S::Email => ("email", true),
        S::Name => ("TRIM(name)", true),
        S::Participant => ("participant_number", false),
        S::Delivery => ("delivery", true),
        S::Accepted => ("accepted", false),
        S::Opened => ("opened", false),
        S::Clicked => ("clicked", false),
        S::Submitted => ("submitted", false),
        S::Reported => ("reports", false),
    };
    let column = if text {
        match provider {
            "mysql" => format!("CAST({column} AS BINARY)"),
            "postgres" => format!("{column} COLLATE \"C\""),
            _ => format!("{column} COLLATE BINARY"),
        }
    } else {
        column.to_owned()
    };
    let direction = match filter.order {
        SortDirection::Asc => "ASC",
        SortDirection::Desc => "DESC",
    };
    format!("{column} {direction},id ASC")
}

pub(crate) fn event_order(filter: &Filter, provider: &str) -> String {
    use ruphish_domain::reporting::{EventSort as S, SortDirection};
    let normalized_time = format!(
        "COALESCE(({}),'')",
        crate::campaigns::sort::timestamp_key("time", provider)
    );
    let column = match (filter.event_sort, provider) {
        (S::Time, _) => &normalized_time,
        (S::Kind, "sqlite") => "message COLLATE BINARY",
        (S::Kind, "mysql") => "CAST(message AS BINARY)",
        (S::Kind, _) => "message COLLATE \"C\"",
        (S::Source, "sqlite") => "source COLLATE BINARY",
        (S::Source, "mysql") => "CAST(source AS BINARY)",
        (S::Source, _) => "source COLLATE \"C\"",
        (S::PasswordPresent, "sqlite") => {
            "CASE WHEN json_valid(details) THEN CASE json_type(details,'$.password_present') WHEN 'true' THEN 1 WHEN 'false' THEN 0 ELSE -1 END ELSE -1 END"
        }
        (S::PasswordPresent, "mysql") => {
            "CASE WHEN json_valid(details) THEN CASE WHEN JSON_TYPE(JSON_EXTRACT(details,'$.password_present')) COLLATE utf8mb4_bin='BOOLEAN' THEN CASE WHEN JSON_EXTRACT(details,'$.password_present')=CAST('true' AS JSON) THEN 1 ELSE 0 END ELSE -1 END ELSE -1 END"
        }
        (S::PasswordPresent, _) => {
            "CASE WHEN details IS JSON OBJECT THEN CASE details::jsonb->'password_present' WHEN 'true'::jsonb THEN 1 WHEN 'false'::jsonb THEN 0 ELSE -1 END ELSE -1 END"
        }
    };
    let direction = if filter.event_order == SortDirection::Asc {
        "ASC"
    } else {
        "DESC"
    };
    format!("{column} {direction},id {direction}")
}

/// Accumulate first matching actions; quiet intervals retain the participant totals.
pub(crate) fn participant_buckets(
    increments: std::collections::BTreeMap<i64, [i64; 5]>,
    last: i64,
    width: i64,
) -> Vec<Bucket> {
    let Some(mut time) = increments.keys().next().copied() else {
        return Vec::new();
    };
    let mut counts = [0; 5];
    let mut buckets = Vec::new();
    while time <= last {
        if let Some(added) = increments.get(&time) {
            for (total, count) in counts.iter_mut().zip(added) {
                *total += count;
            }
        }
        buckets.push(Bucket { time, counts });
        time += width;
    }
    buckets
}

/// The campaign creation instant in UTC seconds, from its stored text.
pub(crate) fn created_second(created_date: Option<String>) -> Option<i64> {
    ruphish_application::datetime::parse_stored(&created_date.unwrap_or_default())
        .ok()
        .map(|time| time.as_second())
}

/// Delivery, dates and counts shared by both reporting modes' rows; `latest` is the row's latest
/// event in UTC seconds. `storage` is the provider's classification of a read failure.
fn reported<R, S>(
    row: &R,
    subject: S,
    created: Option<i64>,
    storage: fn(sqlx::Error) -> Error,
) -> Result<Recipient<S>, Error>
where
    R: sqlx::Row,
    for<'c> &'c str: sqlx::ColumnIndex<R>,
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Option<i64>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
{
    let count = |column: &str| row.try_get::<i64, _>(column).map_err(storage);
    Ok(Recipient {
        subject,
        // Every recipient has a delivery; a missing row is corrupt state.
        delivery: ruphish_domain::campaign::DeliveryState::from_stored(
            &row.try_get::<String, _>("delivery").map_err(storage)?,
        )
        .ok_or(Error::Internal)?,
        send_date: row.try_get("due").map_err(storage)?,
        modified_date: ruphish_domain::campaign::recipient_modified(
            row.try_get("latest").map_err(storage)?,
            created,
        ),
        counts: [
            count("accepted")?,
            count("opened")?,
            count("clicked")?,
            count("submitted")?,
            count("reports")?,
        ],
    })
}

/// One identified recipient row of a report page.
pub(crate) fn recipient<R>(
    row: &R,
    created: Option<i64>,
    storage: fn(sqlx::Error) -> Error,
) -> Result<Recipient<Person>, Error>
where
    R: sqlx::Row,
    for<'c> &'c str: sqlx::ColumnIndex<R>,
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Option<i64>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
{
    let person = Person {
        id: row.try_get("id").map_err(storage)?,
        email: row.try_get("email").map_err(storage)?,
        name: row
            .try_get::<String, _>("name")
            .map_err(storage)?
            .trim()
            .into(),
        first_name: row.try_get("first_name").map_err(storage)?,
        last_name: row.try_get("last_name").map_err(storage)?,
        position: row.try_get("position").map_err(storage)?,
    };
    reported(row, person, created, storage)
}

/// One pseudonymous participant row of a report page.
pub(crate) fn participant<R>(
    row: &R,
    created: Option<i64>,
    storage: fn(sqlx::Error) -> Error,
) -> Result<Recipient<Pseudonym>, Error>
where
    R: sqlx::Row,
    for<'c> &'c str: sqlx::ColumnIndex<R>,
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Option<i64>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Option<String>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
{
    let pseudonym = pseudonym(row, storage)?.ok_or(Error::Internal)?;
    reported(row, pseudonym, created, storage)
}

/// The pseudonym in a row's `reference` and `participant_number` columns; none for campaign-wide events.
/// A stored reference that is not canonical is corrupt state, never presented.
pub(crate) fn pseudonym<R>(
    row: &R,
    storage: fn(sqlx::Error) -> Error,
) -> Result<Option<Pseudonym>, Error>
where
    R: sqlx::Row,
    for<'c> &'c str: sqlx::ColumnIndex<R>,
    for<'r> Option<i64>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Option<String>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
{
    let reference: Option<String> = row.try_get("reference").map_err(storage)?;
    let number: Option<i64> = row.try_get("participant_number").map_err(storage)?;
    match (reference, number) {
        (None, None) => Ok(None),
        (Some(reference), Some(number)) => Ok(Some(Pseudonym {
            reference: ParticipantReference::parse(&reference).ok_or(Error::Internal)?,
            number,
        })),
        _ => Err(Error::Internal),
    }
}

/// One event row of a report page with the subject its mode presents. Only presence flags
/// leave the stored metadata.
pub(crate) fn event<R, S>(
    row: &R,
    subject: S,
    storage: fn(sqlx::Error) -> Error,
) -> Result<Event<S>, Error>
where
    R: sqlx::Row,
    for<'c> &'c str: sqlx::ColumnIndex<R>,
    for<'r> i64: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> bool: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Option<String>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
{
    let details = row
        .try_get::<Option<String>, _>("details")
        .map_err(storage)?
        .unwrap_or_default();
    let safe: serde_json::Value =
        serde_json::from_str(&crate::participant_privacy::details(&details)).unwrap_or_default();
    Ok(Event {
        subject,
        edited: row.try_get("edited").map_err(storage)?,
        id: row.try_get("id").map_err(storage)?,
        time: row.try_get("time").map_err(storage)?,
        kind: ruphish_domain::events::RecordedKind::from_label(
            row.try_get("message").map_err(storage)?,
        ),
        source: Source::from_stored(&row.try_get::<String, _>("source").map_err(storage)?)
            .ok_or(Error::Internal)?,
        password_present: safe["password_present"].as_bool(),
        username_present: safe["username_present"].as_bool(),
    })
}

/// Identified reporting's subject of an `event_history` row.
pub(crate) fn addressed<R>(row: &R, storage: fn(sqlx::Error) -> Error) -> Result<Addressed, Error>
where
    R: sqlx::Row,
    for<'c> &'c str: sqlx::ColumnIndex<R>,
    for<'r> Option<i64>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> String: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
    for<'r> Option<String>: sqlx::Decode<'r, R::Database> + sqlx::Type<R::Database>,
{
    Ok(Addressed {
        recipient_id: row.try_get("recipient_id").map_err(storage)?,
        email: row.try_get("email").map_err(storage)?,
        client: crate::participant_privacy::client(
            row.try_get::<Option<String>, _>("client")
                .map_err(storage)?
                .as_deref(),
        )?,
    })
}
