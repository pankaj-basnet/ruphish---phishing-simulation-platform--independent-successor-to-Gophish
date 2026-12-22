//! Provider-specific transaction and generated identity mechanics.
crate::event_edit::repository!(sqlx::SqliteConnection, false);
fn storage(error: sqlx::Error) -> Error {
    crate::database::sqlite::resource_error(error)
}
async fn begin(pool: &sqlx::SqlitePool) -> Result<sqlx::Transaction<'_, sqlx::Sqlite>, Error> {
    pool.begin_with("BEGIN IMMEDIATE").await.map_err(storage)
}
async fn snapshot(pool: &sqlx::SqlitePool) -> Result<sqlx::Transaction<'_, sqlx::Sqlite>, Error> {
    pool.begin().await.map_err(storage)
}
async fn commit(tx: sqlx::Transaction<'_, sqlx::Sqlite>) -> Result<(), Error> {
    tx.commit().await.map_err(storage)
}
