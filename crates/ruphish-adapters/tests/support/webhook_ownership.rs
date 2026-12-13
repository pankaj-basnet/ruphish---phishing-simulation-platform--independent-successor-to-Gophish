//! Shared integration configuration, concurrent writes and account lifecycle on each provider.
use super::{query_work::Inspector, *};
use ruphish_application::integrations::WebhookEdit;

const ADMIN: auth::Identity = auth::Identity { id: 1, epoch: 0 };
const OWNER: auth::Identity = auth::Identity { id: 2, epoch: 0 };

fn edit(revision: Option<i64>) -> WebhookEdit {
    WebhookEdit {
        name: "Endpoint".into(),
        url: "https://169.254.169.254/events".into(),
        secret: Some("synthetic-signing-secret".into()),
        active: true,
        revision,
    }
}

async fn contract(db: &Database, inspect: &mut Inspector) {
    inspect.execute("INSERT INTO users(id,username,hash,api_key,role_id,password_change_required,account_locked) VALUES(1,'admin','hash','admin-key',1,FALSE,FALSE),(2,'operator','hash','operator-key',2,FALSE,FALSE),(3,'colleague','hash','colleague-key',2,FALSE,FALSE); INSERT INTO ruphish_auth_state VALUES(1,0),(2,0),(3,0); UPDATE ruphish_settings SET webhooks_enabled=TRUE;").await;
    let repo = db.integrations();
    let accounts = db.accounts();
    let mut own = repo.save_webhook(OWNER, None, edit(None)).await.unwrap();
    let other = repo.save_webhook(ADMIN, None, edit(None)).await.unwrap();
    assert_eq!(repo.webhooks(OWNER).await.unwrap().len(), 2);
    assert_eq!(repo.webhooks(ADMIN).await.unwrap().len(), 2);
    for caller in [ADMIN, auth::Identity { id: 3, epoch: 0 }] {
        assert_eq!(repo.webhook(caller, own.id).await.unwrap().id, own.id);
        let previous = own.revision;
        own = repo
            .save_webhook(caller, Some(own.id), edit(Some(previous)))
            .await
            .unwrap();
        assert_eq!(own.attribution.created_by, Some(OWNER.id));
        assert_eq!(own.attribution.edited_by, Some(caller.id));
        assert!(matches!(
            repo.save_webhook(caller, Some(own.id), edit(Some(previous)))
                .await,
            Err(Error::Changed)
        ));
        assert!(matches!(
            repo.delete_webhook(caller, own.id, Some(previous)).await,
            Err(Error::Changed)
        ));
    }
    assert!(matches!(
        repo.save_webhook(ADMIN, Some(own.id), edit(None)).await,
        Err(Error::RevisionRequired)
    ));
    assert!(matches!(
        repo.delete_webhook(ADMIN, own.id, None).await,
        Err(Error::RevisionRequired)
    ));
    let mut left = edit(Some(own.revision));
    left.name = "Concurrent left".into();
    left.secret = None;
    let mut right = edit(Some(own.revision));
    right.name = "Concurrent right".into();
    right.secret = None;
    let (a, b) = tokio::join!(
        repo.save_webhook(OWNER, Some(own.id), left),
        repo.save_webhook(ADMIN, Some(own.id), right)
    );
    assert_eq!(usize::from(a.is_ok()) + usize::from(b.is_ok()), 1);
    assert!(matches!(
        a.as_ref().err().or(b.as_ref().err()),
        Some(Error::Changed)
    ));
    let previous = own.revision;
    own = a.or(b).unwrap();
    assert_eq!(own.revision, previous + 1);
    assert_eq!(repo.webhook(ADMIN, own.id).await.unwrap().name, own.name);
    assert!(repo.webhook(OWNER, own.id).await.unwrap().has_secret);
    inspect.execute("INSERT INTO campaigns(id,user_id,name,status) VALUES(41,1,'Other creator','In progress'); INSERT INTO results(id,campaign_id,user_id,r_id,email) VALUES(41,41,1,'other-owner','person@example.test');").await;
    inspect.attribute_audience().await;
    inspect.execute("INSERT INTO events(id,campaign_id,participant_id,time,kind,source) SELECT 41,41,participant_id,'2026-01-01T00:00:00Z','link_clicked','public' FROM ruphish_participant_recipients WHERE result_id=41; DELETE FROM ruphish_webhook_jobs; INSERT INTO ruphish_webhook_jobs(webhook_id,revision,event_id) SELECT webhook_id,revision,41 FROM ruphish_webhook_state;").await;
    // Configuration ownership does not bind delivery to the creator's session or campaigns.
    let locked = accounts
        .write(
            ADMIN,
            auth::Write::Save {
                target: Some(OWNER),
                hash: None,
                edit: auth::Edit {
                    username: "operator".into(),
                    password: String::new(),
                    role: "user".into(),
                    password_change_required: false,
                    account_locked: true,
                },
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert!(repo.webhooks(OWNER).await.is_err());
    repo.deliver_webhooks().await.unwrap();
    assert_eq!(
        inspect
            .scalar("SELECT count(*) FROM ruphish_webhook_attempts WHERE finished IS NOT NULL")
            .await,
        2
    );
    assert_eq!(
        inspect
            .scalar("SELECT count(*) FROM ruphish_webhook_attempts WHERE code='accepted'")
            .await,
        0,
        "outbound policy prevents real traffic to the fixture destination"
    );
    inspect
        .execute("UPDATE ruphish_webhook_jobs SET state='retry',due=0")
        .await;
    let (removed, delivered) = tokio::join!(
        accounts.write(ADMIN, auth::Write::Delete(locked.identity.id)),
        repo.deliver_webhooks()
    );
    removed.unwrap();
    delivered.unwrap();
    for table in ["webhooks", "ruphish_webhook_state", "ruphish_webhook_jobs"] {
        assert_eq!(
            inspect
                .scalar(&format!("SELECT count(*) FROM {table}"))
                .await,
            2,
            "account deletion preserves shared {table}"
        );
    }
    assert_eq!(inspect.scalar("SELECT count(*) FROM ruphish_webhook_attempts a LEFT JOIN ruphish_webhook_jobs j ON j.id=a.job_id WHERE j.id IS NULL").await, 0);
    assert_eq!(repo.webhook(ADMIN, other.id).await.unwrap().id, other.id);
    assert_eq!(
        inspect
            .scalar("SELECT count(*) FROM campaigns WHERE id=41")
            .await,
        1
    );
    // Deletion remains available while the global feature is disabled.
    inspect
        .execute("UPDATE ruphish_settings SET webhooks_enabled=FALSE")
        .await;
    repo.delete_webhook(ADMIN, other.id, Some(other.revision))
        .await
        .unwrap();
    repo.delete_webhook(ADMIN, own.id, Some(own.revision))
        .await
        .unwrap();
    for table in [
        "webhooks",
        "ruphish_webhook_state",
        "ruphish_webhook_jobs",
        "ruphish_webhook_attempts",
    ] {
        assert_eq!(
            inspect
                .scalar(&format!("SELECT count(*) FROM {table}"))
                .await,
            0
        );
    }
}

/// A webhook another claimer holds does not stall delivery to other webhooks with due work.
async fn held_webhook_leaves_others_deliverable(db: &Database, inspect: &mut Inspector) {
    inspect.execute("INSERT INTO users(id,username,hash,api_key,role_id,password_change_required,account_locked) VALUES(1,'admin','hash','admin-key',1,FALSE,FALSE); INSERT INTO ruphish_auth_state VALUES(1,0); UPDATE ruphish_settings SET webhooks_enabled=TRUE;").await;
    let repo = db.integrations();
    for _ in 0..2 {
        repo.save_webhook(ADMIN, None, edit(None)).await.unwrap();
    }
    inspect.execute("INSERT INTO campaigns(id,user_id,name,status) VALUES(41,1,'Held','In progress'); INSERT INTO events(id,campaign_id,time,kind,source) VALUES(41,41,'2026-01-01T00:00:00Z','campaign_created','application'); DELETE FROM ruphish_webhook_jobs; INSERT INTO ruphish_webhook_jobs(webhook_id,revision,event_id) SELECT webhook_id,revision,41 FROM ruphish_webhook_state;").await;
    // Every claimer orders candidates alike, so the earliest webhook is the one each tries first.
    let held = inspect
        .scalar("SELECT webhook_id FROM ruphish_webhook_jobs ORDER BY due,id LIMIT 1")
        .await;
    inspect
        .execute(&format!(
            "BEGIN; SELECT id FROM webhooks WHERE id={held} FOR UPDATE"
        ))
        .await;
    repo.deliver_webhooks().await.unwrap();
    inspect.execute("COMMIT").await;
    let finished = |comparison: &str| {
        format!(
            "SELECT count(*) FROM ruphish_webhook_attempts a JOIN ruphish_webhook_jobs j ON j.id=a.job_id WHERE a.finished IS NOT NULL AND j.webhook_id{comparison}{held}"
        )
    };
    assert_eq!(
        inspect.scalar(&finished("<>")).await,
        1,
        "the other webhook delivers"
    );
    assert_eq!(
        inspect.scalar(&finished("=")).await,
        0,
        "the held webhook waits"
    );
}

#[tokio::test]
async fn sqlite_webhook_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("webhooks.db");
    let db = database::open(Config::Sqlite { path: path.clone() }, Policy::default())
        .await
        .unwrap();
    let connection = sqlx::SqliteConnection::connect_with(
        &sqlx::sqlite::SqliteConnectOptions::new().filename(path),
    )
    .await
    .unwrap();
    contract(&db, &mut Inspector::Sqlite(connection)).await;
    db.close().await;
}

#[tokio::test]
#[ignore = "Requires canonical MySQL fixture"]
async fn mysql_webhook_ownership() {
    let (connection, config) = fixture().await;
    let db = database::open(Config::MySql(config.clone()), Policy::default())
        .await
        .unwrap();
    let mut inspect = Inspector::Mysql(connection);
    contract(&db, &mut inspect).await;
    db.close().await;
    inspect
        .execute(&format!("DROP DATABASE `{}`", config.database))
        .await;
}

#[tokio::test]
#[ignore = "Requires canonical PostgreSQL fixture"]
async fn postgres_webhook_ownership() {
    let (mut admin, config) = postgres_fixture().await;
    let db = database::open(Config::Postgres(config.clone()), Policy::default())
        .await
        .unwrap();
    let mut inspect = Inspector::Postgres(postgres_inspect(&config).await);
    contract(&db, &mut inspect).await;
    drop(inspect);
    db.close().await;
    postgres_cleanup(&mut admin, &config).await;
}

#[tokio::test]
#[ignore = "Requires canonical MySQL fixture"]
async fn mysql_held_webhook_leaves_others_deliverable() {
    let (connection, config) = fixture().await;
    let db = database::open(Config::MySql(config.clone()), Policy::default())
        .await
        .unwrap();
    let mut inspect = Inspector::Mysql(connection);
    held_webhook_leaves_others_deliverable(&db, &mut inspect).await;
    db.close().await;
    inspect
        .execute(&format!("DROP DATABASE `{}`", config.database))
        .await;
}

#[tokio::test]
#[ignore = "Requires canonical PostgreSQL fixture"]
async fn postgres_held_webhook_leaves_others_deliverable() {
    let (mut admin, config) = postgres_fixture().await;
    let db = database::open(Config::Postgres(config.clone()), Policy::default())
        .await
        .unwrap();
    let mut inspect = Inspector::Postgres(postgres_inspect(&config).await);
    held_webhook_leaves_others_deliverable(&db, &mut inspect).await;
    drop(inspect);
    db.close().await;
    postgres_cleanup(&mut admin, &config).await;
}

#[tokio::test]
#[ignore = "Requires canonical MySQL fixture"]
async fn mysql_legacy_webhook_creator_is_unknown_without_an_administrator() {
    let (mut connection, config) = fixture().await;
    latest_legacy(&mut connection).await;
    sqlx::raw_sql("INSERT INTO users(id,username,hash,api_key,role_id) VALUES(5,'normal','hash','normal-key',2),(17,'admin','hash','admin-key',1),(31,'other-admin','hash','other-key',1); INSERT INTO webhooks(id,name,url,secret,is_active) VALUES(71,'Imported','https://receiver.example.test/hook','preserved-secret',1); DELETE FROM role_permissions WHERE permission_id=(SELECT id FROM permissions WHERE slug='modify_system');").execute(&mut connection).await.unwrap();
    let db = database::open(Config::MySql(config.clone()), Policy::default())
        .await
        .unwrap();
    assert_eq!(
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT owner_id FROM ruphish_webhook_state WHERE webhook_id=71"
        )
        .fetch_one(&mut connection)
        .await
        .unwrap(),
        None
    );
    assert!(
        db.integrations()
            .webhook(auth::Identity { id: 17, epoch: 0 }, 71)
            .await
            .unwrap()
            .has_secret
    );
    assert!(
        db.integrations()
            .webhook(auth::Identity { id: 31, epoch: 0 }, 71)
            .await
            .unwrap()
            .has_secret
    );
    db.close().await;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "DROP DATABASE `{}`",
        config.database
    )))
    .execute(&mut connection)
    .await
    .unwrap();
}
