//! Startup owns a dedicated connection throughout recognition and migration.
//! Legacy publication is one atomic InnoDB RENAME, retaining the original tables.
use crate::database::mysql::startup::preflight;
use crate::database::mysql::storage_error;
use crate::database::{Error, MySqlConfig, migrations::MySqlSchema};
use sha2::{Digest, Sha256};
use sqlx::{
    Connection, MySqlConnection, Row, SqlSafeStr,
    migrate::{Migrate, Migration, MigrationType, Migrator},
};
use std::{borrow::Cow, collections::BTreeSet};

use super::forward::{Effect, FORWARD, Forward, Object};

pub(in crate::database::mysql) const BASELINE: &str =
    include_str!("../../../../migrations/mysql/1_baseline.sql");
const JOURNAL: &str = "_ruphish_upgrade";
pub(in crate::database::mysql) const STAGE: &str = "rp_stage_";
const ORIGINAL: &str = "rp_original_";

fn baseline() -> Migration {
    Migration::new(
        1,
        Cow::Borrowed("release baseline"),
        MigrationType::Simple,
        BASELINE.into_sql_str(),
        false,
    )
}

fn migration(forward: &Forward) -> Migration {
    Migration::new(
        forward.version,
        Cow::Borrowed(forward.description),
        MigrationType::Simple,
        sqlx::AssertSqlSafe(forward.text()).into_sql_str(),
        false,
    )
}

fn migrator() -> Migrator {
    Migrator {
        migrations: Cow::Owned(
            std::iter::once(baseline())
                .chain(FORWARD.iter().map(migration))
                .collect(),
        ),
        locking: false,
        ..Migrator::DEFAULT
    }
}

/// Bring a recognized schema to the current version.
///
/// SQLx applies only the baseline and rejects dirty and unknown versions; it compares
/// checksums only up to that target, so every recorded checksum is verified before any
/// forward step runs. MySQL commits DDL implicitly, so SQLx would record an interrupted
/// forward migration as dirty and permanently unopenable. Forward migrations instead run
/// their explicit steps under a durable progress marker (see `forward`).
async fn apply(c: &mut MySqlConnection) -> Result<(), Error> {
    let migrator = migrator();
    migrator
        .run_direct(Some(1), &mut *c, false)
        .await
        .map_err(|_| Error::UnsupportedSchema)?;
    let applied = c
        .list_applied_migrations(&migrator.table_name)
        .await
        .map_err(|_| Error::UnsupportedSchema)?;
    if !applied.iter().all(|applied| {
        migrator
            .iter()
            .any(|known| known.version == applied.version && known.checksum == applied.checksum)
    }) {
        return Err(Error::UnsupportedSchema);
    }
    let marker = progress(c).await?;
    for step in &FORWARD {
        let recorded = applied
            .iter()
            .any(|applied| applied.version == step.version);
        let phase = marker
            .as_ref()
            .filter(|(version, _)| *version == step.version)
            .map(|(_, phase)| phase.as_str());
        forward(c, step, recorded, phase).await?;
    }
    migrator
        .run_direct(None, &mut *c, false)
        .await
        .map_err(|_| Error::UnsupportedSchema)
}

/// The durable progress of the one forward migration in flight. It is created before the
/// migration's first DDL step and dropped once its last removal step is done, so a complete
/// schema has no marker and its objects are never re-evaluated.
const PROGRESS: &str = "_ruphish_migration_progress";

/// The in-flight forward migration and its phase, `schema` or `removal`; none when every
/// recorded migration is complete. A marker table without a row was created by a start
/// stopped before the migration's first step.
async fn progress(c: &mut MySqlConnection) -> Result<Option<(i64, String)>, Error> {
    if !names(c).await?.contains(PROGRESS) {
        return Ok(None);
    }
    let rows: Vec<(i64, String)> =
        sqlx::query_as("SELECT version,phase FROM _ruphish_migration_progress")
            .fetch_all(&mut *c)
            .await
            .map_err(storage_error)?;
    match rows.as_slice() {
        [] => Ok(None),
        [row] => Ok(Some(row.clone())),
        _ => Err(Error::UnsupportedSchema),
    }
}

/// Run one forward migration from its recorded state:
///
/// - not recorded and not started: none of the objects it creates may exist yet; the marker
///   enters the schema phase before the first DDL step;
/// - schema phase: an interrupted start; steps whose objects exist are skipped;
/// - the data, the history row and the move to the removal phase commit together;
/// - removal phase: removal steps whose objects are gone are skipped, then the marker is
///   dropped, completing the migration;
/// - recorded without a marker: complete, so nothing is evaluated again. An object it
///   removed that reappears is schema drift, which validation rejects.
async fn forward(
    c: &mut MySqlConnection,
    step: &Forward,
    recorded: bool,
    phase: Option<&str>,
) -> Result<(), Error> {
    match (recorded, phase) {
        (true, None) => return Ok(()),
        (true, Some("removal")) => {}
        (false, None) => {
            for ddl in step.schema {
                if let Effect::Create(objects) = ddl.effect
                    && presence(c, objects).await? != Presence::Absent
                {
                    return Err(Error::UnsupportedSchema);
                }
            }
            statement(c, format!("CREATE TABLE IF NOT EXISTS {PROGRESS} (version BIGINT NOT NULL PRIMARY KEY, phase VARCHAR(16) NOT NULL) ENGINE=InnoDB")).await?;
            sqlx::query(
                "INSERT INTO _ruphish_migration_progress(version,phase) VALUES(?,'schema')",
            )
            .bind(step.version)
            .execute(&mut *c)
            .await
            .map_err(storage_error)?;
            schema(c, step).await?;
            record(c, step).await?;
        }
        (false, Some("schema")) => {
            schema(c, step).await?;
            record(c, step).await?;
        }
        _ => return Err(Error::UnsupportedSchema),
    }
    for ddl in step.removal {
        let Effect::Remove(objects) = ddl.effect else {
            return Err(Error::UnsupportedSchema);
        };
        if presence(c, objects).await? == Presence::All {
            statement(c, ddl.sql.to_owned()).await?;
        }
    }
    statement(c, format!("DROP TABLE {PROGRESS}")).await
}

/// Apply each schema step whose objects do not exist yet.
async fn schema(c: &mut MySqlConnection, step: &Forward) -> Result<(), Error> {
    for ddl in step.schema {
        let pending = match ddl.effect {
            Effect::Create(objects) => presence(c, objects).await? == Presence::Absent,
            Effect::Replace => true,
            Effect::Remove(_) => return Err(Error::UnsupportedSchema),
        };
        if pending {
            statement(c, ddl.sql.to_owned()).await?;
        }
    }
    Ok(())
}

/// Commit a forward migration's data together with its history row and the move to its
/// removal phase.
async fn record(c: &mut MySqlConnection, step: &Forward) -> Result<(), Error> {
    let migration = migration(step);
    let mut tx = c.begin().await.map_err(storage_error)?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(step.data))
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
    sqlx::query("INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time) VALUES(?,?,true,?,0)")
        .bind(migration.version)
        .bind(migration.description.as_ref())
        .bind(migration.checksum.as_ref())
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
    let moved = sqlx::query(
        "UPDATE _ruphish_migration_progress SET phase='removal' WHERE version=? AND phase='schema'",
    )
    .bind(step.version)
    .execute(&mut *tx)
    .await
    .map_err(storage_error)?;
    if moved.rows_affected() != 1 {
        return Err(Error::UnsupportedSchema);
    }
    tx.commit().await.map_err(|_| Error::UncertainCommit)
}

/// How many of one step's objects exist.
#[derive(PartialEq, Eq)]
enum Presence {
    All,
    Absent,
}

/// Whether all or none of one step's objects exist. MySQL applies a statement as a whole,
/// so finding only some of them is rejected.
async fn presence(c: &mut MySqlConnection, objects: &[Object]) -> Result<Presence, Error> {
    let mut found = 0;
    for object in objects {
        let (query, binds): (&str, &[&str]) = match object {
            Object::Table(table) => (TABLE, &[table]),
            Object::Column(table, column) => (COLUMN, &[table, column]),
            Object::Index(table, index) => (INDEX, &[table, index]),
        };
        let mut query = sqlx::query_scalar::<_, bool>(query);
        for bind in binds {
            query = query.bind(*bind);
        }
        if query.fetch_one(&mut *c).await.map_err(storage_error)? {
            found += 1;
        }
    }
    match found {
        0 => Ok(Presence::Absent),
        n if n == objects.len() => Ok(Presence::All),
        _ => Err(Error::UnsupportedSchema),
    }
}

const TABLE: &str = "SELECT EXISTS(SELECT 1 FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=?)";
const COLUMN: &str = "SELECT EXISTS(SELECT 1 FROM information_schema.COLUMNS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=? AND COLUMN_NAME=?)";
const INDEX: &str = "SELECT EXISTS(SELECT 1 FROM information_schema.STATISTICS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME=? AND INDEX_NAME=?)";

/// Tables forward migrations remove once their data has moved.
fn removed_tables() -> BTreeSet<String> {
    FORWARD
        .iter()
        .flat_map(Forward::removed_tables)
        .map(str::to_owned)
        .collect()
}

pub(in crate::database::mysql) fn tables() -> BTreeSet<String> {
    BASELINE
        .lines()
        .filter_map(|line| line.strip_prefix("CREATE TABLE "))
        .filter_map(|line| line.split_whitespace().next())
        .map(|name| name.trim_matches('`').to_owned())
        .collect()
}

pub(in crate::database::mysql) async fn names(
    c: &mut MySqlConnection,
) -> Result<BTreeSet<String>, Error> {
    sqlx::query_scalar::<_, String>("SELECT TABLE_NAME FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE() ORDER BY TABLE_NAME")
        .fetch_all(c).await.map(|v| v.into_iter().collect()).map_err(storage_error)
}

pub(in crate::database::mysql) async fn prepare(
    c: &mut MySqlConnection,
    config: &MySqlConfig,
) -> Result<(), Error> {
    let (_, lock) = preflight::acquire(c, config).await?;
    let existing = names(c).await?;
    if existing.contains(JOURNAL) {
        resume(c, config).await?;
    } else if existing.contains("_sqlx_migrations") {
        // SQLx checks unknown, dirty and modified versions. It never blesses them.
        apply(c).await?;
    } else {
        match preflight::assess(c).await? {
            MySqlSchema::Empty => apply(c).await?,
            MySqlSchema::Gophish {
                version,
                requires_legacy_timezone,
            } => {
                if requires_legacy_timezone && config.legacy_timezone.is_none() {
                    return Err(Error::Invalid("Pre-UTC Gophish dates require mysql.legacy_timezone (an explicit UTC offset, for example +00:00)".into()));
                }
                crate::database::mysql::startup::upgrade::validate_source(c, version).await?;
                sqlx::raw_sql("CREATE TABLE _ruphish_upgrade(id BIGINT NOT NULL PRIMARY KEY, source_version BIGINT NOT NULL, checksum VARCHAR(64) NOT NULL, phase VARCHAR(32) NOT NULL, source_tables LONGTEXT NOT NULL, timezone VARCHAR(6) NOT NULL) ENGINE=InnoDB").execute(&mut *c).await.map_err(storage_error)?;
                sqlx::query("INSERT INTO _ruphish_upgrade VALUES(1,?,?,'preparing',?,?)")
                    .bind(version)
                    .bind(checksum())
                    .bind(serde_json::to_string(&existing).map_err(|_| Error::UnsupportedSchema)?)
                    .bind(config.legacy_timezone.as_deref().unwrap_or("+00:00"))
                    .execute(&mut *c)
                    .await
                    .map_err(storage_error)?;
                resume(c, config).await?;
            }
        }
    }
    validate_current(c).await?;
    preflight::release(c, &lock).await
}

fn checksum() -> String {
    let mut hash = Sha256::new();
    hash.update(BASELINE.as_bytes());
    hash.update(b"gophish-to-release-v1");
    hex::encode(hash.finalize())
}

async fn resume(c: &mut MySqlConnection, _config: &MySqlConfig) -> Result<(), Error> {
    let row = sqlx::query("SELECT source_version,checksum,phase,source_tables,timezone FROM _ruphish_upgrade WHERE id=1")
        .fetch_optional(&mut *c).await.map_err(storage_error)?.ok_or(Error::UnsupportedSchema)?;
    if row
        .try_get::<String, _>("checksum")
        .map_err(storage_error)?
        != checksum()
    {
        return Err(Error::UnsupportedSchema);
    }
    let source: BTreeSet<String> = serde_json::from_str(
        &row.try_get::<String, _>("source_tables")
            .map_err(storage_error)?,
    )
    .map_err(|_| Error::UnsupportedSchema)?;
    if source.is_empty()
        || source
            .iter()
            .any(|s| !identifier(s) || s.starts_with("rp_") || s.starts_with('_'))
    {
        return Err(Error::UnsupportedSchema);
    }
    let phase: String = row.try_get("phase").map_err(storage_error)?;
    let version = row.try_get("source_version").map_err(storage_error)?;
    let zone: String = row.try_get("timezone").map_err(storage_error)?;
    let expected = tables();
    let actual = names(c).await?;
    // Forward migrations may already have removed baseline tables of a published conversion.
    let removed = removed_tables();
    let published = source
        .iter()
        .all(|name| actual.contains(&format!("{ORIGINAL}{name}")))
        && expected
            .iter()
            .all(|name| removed.contains(name) || actual.contains(name))
        && !actual.iter().any(|name| name.starts_with(STAGE));
    if !published {
        if !matches!(phase.as_str(), "preparing" | "copied")
            || !source.iter().all(|name| actual.contains(name))
            || actual.iter().any(|name| name.starts_with(ORIGINAL))
        {
            return Err(Error::UnsupportedSchema);
        }
        let allowed: BTreeSet<_> = source
            .iter()
            .cloned()
            .chain(expected.iter().map(|n| format!("{STAGE}{n}")))
            .chain([JOURNAL.to_owned()])
            .collect();
        if !actual.is_subset(&allowed) {
            return Err(Error::UnsupportedSchema);
        }
        // A committed copy can be published after interruption without copying again.
        if phase == "preparing" {
            // Only staging tables owned by this exact, recognized journal are disposable.
            // The legacy source has not been changed; a partial DDL stage is rebuilt.
            for name in expected.iter().rev() {
                let name = format!("{STAGE}{name}");
                if actual.contains(&name) {
                    statement(c, format!("DROP TABLE `{name}`")).await?;
                }
            }
            create_stage(c).await?;
            let mut tx = c.begin().await.map_err(storage_error)?;
            crate::database::mysql::startup::upgrade::copy(&mut tx, version, &zone).await?;
            sqlx::query("UPDATE _ruphish_upgrade SET phase='copied' WHERE id=1")
                .execute(&mut *tx)
                .await
                .map_err(storage_error)?;
            tx.commit().await.map_err(|_| Error::UncertainCommit)?;
        }
        preserve_sequences(c, &source, &expected).await?;
        let pairs: Vec<_> = source
            .iter()
            .map(|n| format!("`{n}` TO `{ORIGINAL}{n}`"))
            .chain(expected.iter().map(|n| format!("`{STAGE}{n}` TO `{n}`")))
            .collect();
        statement(c, format!("RENAME TABLE {}", pairs.join(","))).await?;
    }
    // The atomic rename is its own durable publication marker. A disconnect between
    // rename and history publication is reconciled from complete table-name sets.
    if phase != "published" {
        // Views are published after the table rename. Retrying an interrupted
        // publication is safe. The complete schema is validated after forward migrations.
        let (_, views) = BASELINE
            .split_once("-- Views")
            .ok_or(Error::UnsupportedSchema)?;
        statement(c, views.replace("CREATE VIEW ", "CREATE OR REPLACE VIEW ")).await?;
    }
    let migration = baseline();
    sqlx::raw_sql("CREATE TABLE IF NOT EXISTS _sqlx_migrations (version BIGINT PRIMARY KEY, description TEXT NOT NULL, installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP, success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL)").execute(&mut *c).await.map_err(storage_error)?;
    let mut tx = c.begin().await.map_err(storage_error)?;
    let recorded: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM _sqlx_migrations WHERE version=1)")
            .fetch_one(&mut *tx)
            .await
            .map_err(storage_error)?;
    if !recorded {
        crate::database::mysql::campaigns::freeze_imported(&mut tx)
            .await
            .map_err(|error| match error {
                ruphish_application::resources::Error::Storage(error) => error,
                _ => Error::UnsupportedSchema,
            })?;
        sqlx::query("INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time) VALUES(1,'release baseline',true,?,0)")
            .bind(migration.checksum.as_ref()).execute(&mut *tx).await.map_err(storage_error)?;
    }
    sqlx::query("UPDATE _ruphish_upgrade SET phase='published' WHERE id=1")
        .execute(&mut *tx)
        .await
        .map_err(storage_error)?;
    tx.commit().await.map_err(|_| Error::UncertainCommit)?;
    // Converted data then moves through forward migrations like any release database.
    apply(c).await
}

async fn preserve_sequences(
    c: &mut MySqlConnection,
    source: &BTreeSet<String>,
    destination: &BTreeSet<String>,
) -> Result<(), Error> {
    // Metadata statistics may otherwise cache an older allocation counter. These
    // ALTERs must run outside the copy transaction (DDL implicitly commits), and
    // are safe to repeat in the durable `copied` phase before atomic publication.
    sqlx::query("SET SESSION information_schema_stats_expiry=0")
        .execute(&mut *c)
        .await
        .map_err(storage_error)?;
    let rows: Vec<(String, u64)> = sqlx::query_as(
        "SELECT TABLE_NAME,AUTO_INCREMENT FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE() AND AUTO_INCREMENT IS NOT NULL",
    ).fetch_all(&mut *c).await.map_err(storage_error)?;
    for (table, next) in rows {
        // Both sets contain recognized identifiers; Goose history is not copied.
        if source.contains(&table) && destination.contains(&table) {
            statement(
                c,
                format!("ALTER TABLE `{STAGE}{table}` AUTO_INCREMENT={next}"),
            )
            .await?;
        }
    }
    Ok(())
}

async fn create_stage(c: &mut MySqlConnection) -> Result<(), Error> {
    // This transforms identifiers in our embedded DDL only, never runtime SQL or input.
    // Longest first prevents a table name from matching another name's prefix.
    let (tables_sql, _) = BASELINE
        .split_once("-- Views")
        .ok_or(Error::UnsupportedSchema)?;
    let mut ddl = tables_sql.to_owned();
    let mut known: Vec<_> = tables().into_iter().collect();
    known.sort_by_key(|n| std::cmp::Reverse(n.len()));
    for name in known {
        ddl = ddl.replace(&format!("`{name}`"), &format!("`{STAGE}{name}`"));
        for prefix in ["CREATE TABLE ", "INSERT INTO ", "ON "] {
            ddl = ddl.replace(
                &format!("{prefix}{name} "),
                &format!("{prefix}{STAGE}{name} "),
            );
            ddl = ddl.replace(
                &format!("{prefix}{name}("),
                &format!("{prefix}{STAGE}{name}("),
            );
        }
    }
    statement(c, ddl).await
}

pub(in crate::database::mysql) fn identifier(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

pub(in crate::database::mysql) async fn statement(
    c: &mut MySqlConnection,
    sql: String,
) -> Result<(), Error> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(c)
        .await
        .map_err(storage_error)?;
    Ok(())
}

fn current_tables() -> BTreeSet<String> {
    let removed = removed_tables();
    tables()
        .into_iter()
        .chain(
            FORWARD
                .iter()
                .flat_map(Forward::created_tables)
                .map(str::to_owned),
        )
        .filter(|name| !removed.contains(name))
        .chain(["event_history".into(), "ruphish_domain_policy".into()])
        .collect()
}
async fn validate_current(c: &mut MySqlConnection) -> Result<(), Error> {
    let actual = names(c).await?;
    let expected = current_tables();
    if !expected.is_subset(&actual) {
        return Err(Error::UnsupportedSchema);
    }
    let backup = if actual.contains(JOURNAL) {
        let json: String = sqlx::query_scalar(
            "SELECT source_tables FROM _ruphish_upgrade WHERE id=1 AND phase='published'",
        )
        .fetch_one(&mut *c)
        .await
        .map_err(storage_error)?;
        serde_json::from_str::<BTreeSet<String>>(&json).map_err(|_| Error::UnsupportedSchema)?
    } else {
        BTreeSet::new()
    };
    let allowed: BTreeSet<_> = expected
        .into_iter()
        .chain(["_sqlx_migrations".to_owned()])
        .chain(actual.contains(JOURNAL).then(|| JOURNAL.to_owned()))
        .chain(backup.iter().map(|n| format!("{ORIGINAL}{n}")))
        .collect();
    if actual != allowed {
        return Err(Error::UnsupportedSchema);
    }
    let customized:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA=DATABASE()) OR EXISTS(SELECT 1 FROM information_schema.REFERENTIAL_CONSTRAINTS WHERE CONSTRAINT_SCHEMA=DATABASE()) OR EXISTS(SELECT 1 FROM information_schema.TABLES WHERE TABLE_SCHEMA=DATABASE() AND (ENGINE<>'InnoDB' OR (TABLE_TYPE<>'BASE TABLE' AND TABLE_NAME NOT IN ('event_history','ruphish_domain_policy'))))").fetch_one(&mut *c).await.map_err(storage_error)?;
    if customized {
        return Err(Error::UnsupportedSchema);
    }
    validate_columns(c).await?;
    let policy_definition:String=sqlx::query_scalar("SELECT VIEW_DEFINITION FROM information_schema.VIEWS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='ruphish_domain_policy'").fetch_one(&mut *c).await.map_err(storage_error)?;
    let policy_schema: String = sqlx::query_scalar("SELECT DATABASE()")
        .fetch_one(&mut *c)
        .await
        .map_err(storage_error)?;
    if policy_definition
        .replace(&format!("`{policy_schema}`."), "")
        .trim()
        != include_str!("settings_view.sql").trim()
    {
        return Err(Error::UnsupportedSchema);
    }

    let definition: String = sqlx::query_scalar("SELECT VIEW_DEFINITION FROM information_schema.VIEWS WHERE TABLE_SCHEMA=DATABASE() AND TABLE_NAME='event_history'").fetch_one(&mut *c).await.map_err(storage_error)?;
    // The session that created the view decides whether literals carry a charset introducer.
    if definition
        .replace(&format!("`{policy_schema}`."), "")
        .replace("_utf8mb4'", "'")
        .trim()
        != include_str!("history_view.sql").trim()
    {
        return Err(Error::UnsupportedSchema);
    }
    Ok(())
}

async fn validate_columns(c: &mut MySqlConnection) -> Result<(), Error> {
    // Generated from the embedded baseline on the supported server. Compare all
    // behavioral metadata, not merely column types or migration-history hashes.
    let expected: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("schema.json")).map_err(|_| Error::UnsupportedSchema)?;
    let rows: Vec<String> = sqlx::query_scalar(include_str!("schema_inventory.sql"))
        .fetch_all(c)
        .await
        .map_err(storage_error)?;
    let mut application = current_tables();
    application.remove("event_history");
    application.remove("ruphish_domain_policy");
    let mut actual = Vec::new();
    for row in rows {
        let value: serde_json::Value =
            serde_json::from_str(&row).map_err(|_| Error::UnsupportedSchema)?;
        if value
            .get(1)
            .and_then(|v| v.as_str())
            .is_some_and(|table| application.contains(table))
        {
            actual.push(value);
        }
    }
    // Sort locally: catalog collations differ between supported server versions.
    let key = |value: &serde_json::Value| value.to_string();
    actual.sort_by_key(&key);
    let mut expected = expected;
    expected.sort_by_key(key);
    if actual != expected {
        return Err(Error::UnsupportedSchema);
    }
    Ok(())
}
