//! Release migration history. Gophish recognition and conversion live in `legacy`.
use crate::database::sqlite::UpgradeError;
use crate::database::sqlite::startup::legacy;
use crate::database::sqlite::startup::schema;
use sqlx::{
    SqlSafeStr, SqliteConnection,
    migrate::{Migration, MigrationType, Migrator},
};
use std::borrow::Cow;

pub(in crate::database::sqlite) const BASELINE: &str =
    include_str!("../../../../migrations/sqlite/1_baseline.sql");
const REPORTING_PARTICIPANTS: &str =
    include_str!("../../../../migrations/sqlite/2_reporting_participants.sql");
const ADD_VIEWER_ROLE: &str = include_str!("../../../../migrations/sqlite/3_add_viewer_role.sql");

pub(in crate::database::sqlite) fn migrator() -> Migrator {
    Migrator {
        migrations: Cow::Owned(vec![
            Migration::new(
                1,
                Cow::Borrowed("release baseline"),
                MigrationType::Simple,
                BASELINE.into_sql_str(),
                false,
            ),
            Migration::new(
                2,
                Cow::Borrowed("reporting participants"),
                MigrationType::Simple,
                REPORTING_PARTICIPANTS.into_sql_str(),
                false,
            ),
            Migration::new(
                3,
                Cow::Borrowed("add viewer role"),
                MigrationType::Simple,
                ADD_VIEWER_ROLE.into_sql_str(),
                false,
            ),
        ]),
        locking: false,
        ..Migrator::DEFAULT
    }
}

pub(in crate::database::sqlite) async fn initialize(
    c: &mut SqliteConnection,
) -> Result<(), UpgradeError> {
    apply(c, None).await
}

/// The release baseline alone, the schema Gophish data is converted into.
pub(in crate::database::sqlite) async fn baseline(
    c: &mut SqliteConnection,
) -> Result<(), UpgradeError> {
    apply(c, Some(1)).await
}

async fn apply(c: &mut SqliteConnection, target: Option<i64>) -> Result<(), UpgradeError> {
    migrator()
        .run_direct(target, &mut *c, false)
        .await
        .map_err(|e| UpgradeError::Unrecognized(format!("Application migration failed: {e}")))?;
    Ok(())
}

/// A recognized source, before any mutation. Old Ruphish histories are unsupported.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::database::sqlite) enum Source {
    Application(i64),
    Gophish(i64),
}

pub(in crate::database::sqlite) async fn inspect(
    c: &mut SqliteConnection,
) -> Result<Source, UpgradeError> {
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&mut *c)
        .await?;
    if integrity != "ok" {
        return Err(UpgradeError::Unrecognized(integrity));
    }
    let application: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations')",
    )
    .fetch_one(&mut *c)
    .await?;
    if application {
        let rows: Vec<(i64, bool, Vec<u8>)> = sqlx::query_as(
            "SELECT version,success,checksum FROM _sqlx_migrations ORDER BY version",
        )
        .fetch_all(&mut *c)
        .await?;
        let migrations = migrator();
        if rows.is_empty()
            || rows.len() > migrations.migrations.len()
            || !rows.iter().zip(migrations.iter()).all(
                |((version, success, checksum), expected)| {
                    *version == expected.version
                        && *success
                        && checksum.as_slice() == expected.checksum.as_ref()
                },
            )
        {
            return Err(UpgradeError::Unrecognized(
                "Unsupported Ruphish schema history".into(),
            ));
        }
        let version = rows
            .last()
            .map(|row| row.0)
            .ok_or_else(|| UpgradeError::Unrecognized("Empty application history".into()))?;
        schema::validate_version(c, version).await?;
        Ok(Source::Application(version))
    } else {
        legacy::inspect(c).await.map(Source::Gophish)
    }
}

pub(in crate::database::sqlite) async fn upgrade(
    c: &mut SqliteConnection,
    source: Source,
) -> Result<(), UpgradeError> {
    match source {
        // Later migrations then transform converted data like any release database.
        Source::Gophish(version) => legacy::convert(c, version).await?,
        Source::Application(_) => {}
    }
    initialize(c).await?;
    schema::validate(c).await
}

pub(in crate::database::sqlite) fn current(source: &Source) -> bool {
    matches!(source, Source::Application(version) if migrator().iter().last().is_some_and(|migration| migration.version == *version))
}
