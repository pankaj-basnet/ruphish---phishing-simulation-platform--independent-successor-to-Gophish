//! Short operation histories against two independent stores sharing one database.
use ruphish_adapters::database::SessionStore;
use time::{Duration, OffsetDateTime};
use tower_sessions_core::{SessionStore as _, session::Record};

#[derive(Clone, Copy, Debug)]
enum Operation {
    Save,
    Expire,
    Logout,
}

pub(super) async fn check(first: &SessionStore, second: &SessionStore) {
    let operations = [Operation::Save, Operation::Expire, Operation::Logout];
    for a in operations {
        for b in operations {
            for c in operations {
                history([a, b, c], first, second).await;
            }
        }
    }
}

async fn history(operations: [Operation; 3], first: &SessionStore, second: &SessionStore) {
    let mut original = Record {
        id: Default::default(),
        data: Default::default(),
        expiry_date: OffsetDateTime::now_utc() + Duration::days(1),
    };
    original.data.insert("revision".into(), 0.into());
    first.create(&mut original).await.unwrap();
    let mut expected = Some(0);
    for (step, operation) in operations.iter().enumerate() {
        let (writer, observer) = if step % 2 == 0 {
            (second, first)
        } else {
            (first, second)
        };
        match operation {
            Operation::Logout => {
                writer.delete(&original.id).await.unwrap();
                expected = None;
            }
            Operation::Save | Operation::Expire => {
                // A stale request can still hold the original live record after expiry or logout.
                let mut pending = original.clone();
                let revision = step + 1;
                pending.data.insert("revision".into(), revision.into());
                if matches!(operation, Operation::Expire) {
                    pending.expiry_date = OffsetDateTime::UNIX_EPOCH;
                }
                assert_eq!(
                    writer.save(&pending).await.is_ok(),
                    expected.is_some(),
                    "{operations:?} at {step}"
                );
                expected = match operation {
                    Operation::Save => expected.map(|_| revision),
                    _ => None,
                };
            }
        }
        let loaded = observer.load(&original.id).await.unwrap();
        assert_eq!(
            loaded.map(|record| record.data["revision"].clone()),
            expected.map(serde_json::Value::from),
            "{operations:?} at {step}"
        );
    }
    first.delete(&original.id).await.unwrap();
}
