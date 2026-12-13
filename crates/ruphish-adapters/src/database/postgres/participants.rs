//! PostgreSQL participant allocation, observation and removal; see `database::participants`.
crate::database::participants::repository!(sqlx::PgConnection, true);
