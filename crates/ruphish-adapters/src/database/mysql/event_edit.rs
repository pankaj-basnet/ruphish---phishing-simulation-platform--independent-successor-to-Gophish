//! Provider-specific transaction and generated identity mechanics.
crate::event_edit::repository!(sqlx::MySqlConnection, false);
fn storage(error: sqlx::Error) -> Error {
    crate::database::mysql::resource_error(error)
}
async fn begin(pool: &sqlx::MySqlPool) -> Result<sqlx::Transaction<'_, sqlx::MySql>, Error> {
    crate::database::mysql::locks::write(pool)
        .await
        .map_err(storage)
}
async fn snapshot(pool: &sqlx::MySqlPool) -> Result<sqlx::Transaction<'_, sqlx::MySql>, Error> {
    crate::database::mysql::locks::snapshot(pool)
        .await
        .map_err(storage)
}
async fn commit(tx: sqlx::Transaction<'_, sqlx::MySql>) -> Result<(), Error> {
    tx.commit()
        .await
        .map_err(|e| Error::Storage(crate::database::mysql::commit_error(e)))
}
