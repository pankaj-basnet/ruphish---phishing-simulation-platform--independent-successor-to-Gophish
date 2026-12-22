//! Provider-specific transaction and generated identity mechanics.
crate::event_edit::repository!(sqlx::PgConnection, true);
fn storage(error: sqlx::Error) -> Error {
    crate::database::postgres::resource_error(error)
}
async fn begin(pool: &sqlx::PgPool) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, Error> {
    crate::database::postgres::locks::write(pool)
        .await
        .map_err(storage)
}
async fn snapshot(pool: &sqlx::PgPool) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, Error> {
    crate::database::postgres::locks::snapshot(pool)
        .await
        .map_err(storage)
}
async fn commit(tx: sqlx::Transaction<'_, sqlx::Postgres>) -> Result<(), Error> {
    tx.commit()
        .await
        .map_err(|e| Error::Storage(crate::database::postgres::commit_error(e)))
}
