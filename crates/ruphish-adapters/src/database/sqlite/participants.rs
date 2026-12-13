//! SQLite participant allocation, observation and removal; see `database::participants`.
crate::database::participants::repository!(sqlx::SqliteConnection, false);
