//! Pseudonymous campaigns report the same observations as identified ones, by pseudonym only.
//! The audience carries distinctive identity markers; no report path may return or select by them.
use super::query_work::Inspector;
use super::*;
use ruphish_application::attribution::Saved;
use ruphish_domain::campaign::{DeliveryFailure, DeliveryState, FailureKind, Stage};
use ruphish_domain::events::client_info::{Browser, Device, Info, OperatingSystem};
use ruphish_domain::reporting::{Mode, RecipientSort, SortDirection};

pub(super) const ORIGIN: &str = "https://training.example.test";
/// Client categories recorded with every view and submission.
pub(super) const FIREFOX: Info = Info {
    browser: Browser::Firefox,
    os: OperatingSystem::Linux,
    device: Device::Desktop,
};
/// Identity markers that must never appear in, or select, pseudonymous reports.
pub(super) const MARKERS: [&str; 4] = [
    "zebra-ada@identity-marker.test",
    "Zebraname",
    "Adalind",
    "Marker-Position",
];

fn people() -> Vec<Recipient> {
    ["ada", "bob", "cyd"]
        .into_iter()
        .map(|name| Recipient {
            email: format!("zebra-{name}@identity-marker.test"),
            first_name: if name == "ada" {
                "Adalind".into()
            } else {
                name.into()
            },
            last_name: "Zebraname".into(),
            position: "Marker-Position".into(),
        })
        .collect()
}

pub(super) fn filter() -> reporting::Filter {
    reporting::Filter {
        limit: 50,
        ..Default::default()
    }
}

type Participants = Vec<reporting::Recipient<reporting::Pseudonym>>;
type Events = Vec<reporting::Event<Option<reporting::Pseudonym>>>;

pub(super) fn pseudonymous(analysis: reporting::Analysis) -> (Participants, Events) {
    match analysis.rows {
        reporting::Rows::Pseudonymous {
            participants,
            events,
        } => (participants, events),
        reporting::Rows::Identified { .. } => panic!("a pseudonymous campaign reported identity"),
    }
}

/// Saves the marked audience as a group.
pub(super) async fn audience(db: &Database, actor: auth::Identity, name: &str) -> Saved<Resource> {
    db.resources()
        .save(actor, resource(name, Content::Group(people())), None, None)
        .await
        .unwrap()
}
pub(super) fn selection(group: &Resource) -> campaign::Selection {
    campaign::Selection {
        id: group.id,
        revision: Some(group.revision.to_string()),
    }
}

/// Runs one campaign: two deliveries are accepted and one fails permanently, the first
/// recipient records every observation with repeated submissions, and the second one open.
pub(super) async fn journey(db: &Database, delivery: &campaign::DeliveryView, now: i64) {
    let campaigns = db.campaigns();
    for index in 0..3 {
        let lease = campaigns.claim(now).await.unwrap().unwrap();
        assert_eq!(lease.campaign_id, delivery.campaign.id);
        assert!(campaigns.arm(&lease, now).await.unwrap());
        let outcome = if index == 2 {
            Err(DeliveryFailure::new(
                FailureKind::Permanent,
                Stage::Envelope,
                Some(550),
            ))
        } else {
            Ok(())
        };
        campaigns.finish(&lease, outcome, now).await.unwrap();
    }
    let ada = rid(delivery, "ada");
    let bob = rid(delivery, "bob");
    let submission = || interactions::Action::Submit {
        client: FIREFOX,
        event_id: "a".repeat(32),
        password_present: true,
    };
    for (rid, action, at) in [
        (ada, interactions::Action::Open, now + 10),
        (
            ada,
            interactions::Action::View { client: FIREFOX },
            now + 20,
        ),
        (ada, submission(), now + 30),
        (ada, submission(), now + 31),
        (ada, interactions::Action::Report, now + 40),
        (bob, interactions::Action::Open, now + 50),
    ] {
        db.interactions()
            .interact(ORIGIN, rid, action, at)
            .await
            .unwrap();
    }
}
/// The public tracking identifier of a marked recipient.
pub(super) fn rid<'a>(delivery: &'a campaign::DeliveryView, name: &str) -> &'a str {
    let email = format!("zebra-{name}@identity-marker.test");
    let row = delivery.items.iter().find(|r| r.email == email);
    &row.unwrap().rid
}

pub(super) async fn exercise(
    db: &Database,
    inspect: &mut Inspector,
    actor: auth::Identity,
    mut input: campaign::Create,
    now: i64,
) {
    let group = audience(db, actor, "Pseudonymous markers").await;
    input.groups = vec![selection(&group)];
    input.idempotency = None;
    input.reporting = Mode::Pseudonymous;
    input.name = "Pseudonymous reporting".into();
    let campaigns = db.campaigns();
    let created = campaigns.create(actor, input.clone(), now).await.unwrap();
    let delivery = campaigns
        .deliveries(actor, created.id, 0, 50)
        .await
        .unwrap();
    assert_eq!(delivery.items.len(), 3);
    journey(db, &delivery, now).await;

    let reports = db.reporting();
    let analysis = reports.analysis(actor, created.id, filter()).await.unwrap();
    // Happy path: the same metrics as an identified campaign.
    assert_eq!(analysis.audience, 3);
    assert_eq!(analysis.recipient_total, 3);
    assert_eq!(
        analysis.totals,
        [2, 2, 1, 1, 1],
        "repeated submission counts once"
    );
    assert_eq!(analysis.unique, [2, 2, 1, 1, 1]);
    assert_eq!(analysis.progression, [2, 2, 1, 1, 1]);
    assert!(analysis.first_observed.iter().all(Option::is_some));
    let (participants, events) = pseudonymous(analysis);
    let mut numbers: Vec<_> = participants.iter().map(|p| p.subject.number).collect();
    numbers.sort_unstable();
    assert_eq!(
        numbers,
        [1, 2, 3],
        "participants are numbered in allocation order"
    );
    let mut references: Vec<_> = participants
        .iter()
        .map(|p| p.subject.reference.clone())
        .collect();
    references.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    references.dedup();
    assert_eq!(references.len(), 3);
    for participant in &participants {
        assert_eq!(
            participant.subject.label(),
            format!(
                "participant-{}@pseudonymous.invalid",
                participant.subject.number
            )
        );
        assert!(participant.modified_date.is_some());
    }
    assert_eq!(
        participants
            .iter()
            .filter(|p| p.delivery == DeliveryState::Accepted)
            .count(),
        2
    );
    assert_eq!(
        participants
            .iter()
            .filter(|p| p.delivery == DeliveryState::Failed)
            .count(),
        1,
        "delivery state stays in pseudonymous results"
    );
    let active = participants
        .iter()
        .find(|p| p.counts == [1, 1, 1, 1, 1])
        .expect("the participant with every observation")
        .subject
        .clone();
    assert!(
        events
            .iter()
            .filter(|e| e.subject.as_ref() == Some(&active))
            .count()
            >= 5,
        "the participant's history keeps sent, opened, clicked, submitted and reported events"
    );
    assert!(
        events
            .iter()
            .filter(|e| e.subject.is_some())
            .all(|e| participants
                .iter()
                .any(|p| Some(&p.subject) == e.subject.as_ref())),
        "every participant event names a reported participant"
    );

    // Selecting by pseudonym returns that participant's history only.
    let selected = reports
        .analysis(
            actor,
            created.id,
            reporting::Filter {
                participant: Some(active.reference.clone()),
                ..filter()
            },
        )
        .await
        .unwrap();
    assert_eq!(selected.recipient_total, 1);
    let (only, history) = pseudonymous(selected);
    assert_eq!(only[0].subject, active);
    assert!(history.iter().all(|e| e.subject.as_ref() == Some(&active)));
    let multiple = reports
        .analysis(
            actor,
            created.id,
            reporting::Filter {
                participants: references[..2].to_vec(),
                ..filter()
            },
        )
        .await
        .unwrap();
    assert_eq!(multiple.recipient_total, 2);

    // Search matches the label and the reference, never the identity behind them.
    for term in [
        format!("Participant-{}", active.number),
        active.reference.as_str()[..12].to_uppercase(),
    ] {
        let found = reports
            .analysis(
                actor,
                created.id,
                reporting::Filter {
                    search: term.clone(),
                    ..filter()
                },
            )
            .await
            .unwrap();
        let (rows, _) = pseudonymous(found);
        assert_eq!(rows.len(), 1, "{term}");
        assert_eq!(rows[0].subject, active);
    }
    for marker in MARKERS {
        let probe = reports
            .analysis(
                actor,
                created.id,
                reporting::Filter {
                    search: marker.into(),
                    ..filter()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            (probe.recipient_total, probe.event_total),
            (0, 0),
            "identity is not a query oracle: {marker}"
        );
    }

    // The default order is the participant number; the column orders both ways.
    let order = |analysis: reporting::Analysis| {
        pseudonymous(analysis)
            .0
            .iter()
            .map(|p| p.subject.number)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        order(reports.analysis(actor, created.id, filter()).await.unwrap()),
        [1, 2, 3]
    );
    assert_eq!(
        order(
            reports
                .analysis(
                    actor,
                    created.id,
                    reporting::Filter {
                        sort: Some(RecipientSort::Participant),
                        order: SortDirection::Desc,
                        ..filter()
                    },
                )
                .await
                .unwrap()
        ),
        [3, 2, 1]
    );

    // Adversarial: identity selectors and identity columns are refused, not ignored.
    let audience_row = delivery.items[0].id;
    for (case, probe) in [
        (
            "recipient selector",
            reporting::Filter {
                recipient: Some(audience_row),
                ..filter()
            },
        ),
        (
            "recipient set",
            reporting::Filter {
                recipients: vec![audience_row],
                ..filter()
            },
        ),
        (
            "email column",
            reporting::Filter {
                sort: Some(RecipientSort::Email),
                ..filter()
            },
        ),
        (
            "name column",
            reporting::Filter {
                sort: Some(RecipientSort::Name),
                ..filter()
            },
        ),
    ] {
        assert!(
            matches!(
                reports.analysis(actor, created.id, probe).await,
                Err(Error::Invalid(_))
            ),
            "{case}"
        );
    }
    // A well-formed reference that is not this campaign's selects nothing.
    let foreign = reporting::ParticipantReference::parse(&"0".repeat(32)).unwrap();
    assert!(matches!(
        reports
            .analysis(
                actor,
                created.id,
                reporting::Filter {
                    participant: Some(foreign),
                    ..filter()
                },
            )
            .await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        reports
            .export(actor, created.id, filter(), "csv", "events")
            .await,
        Err(Error::Invalid(code)) if code == "export_pseudonymous_unavailable"
    ));

    // Each campaign allocates fresh references; another campaign's reference selects nothing.
    input.name = "Pseudonymous reporting again".into();
    let again = campaigns.create(actor, input.clone(), now).await.unwrap();
    let (fresh, _) = pseudonymous(reports.analysis(actor, again.id, filter()).await.unwrap());
    assert!(
        fresh
            .iter()
            .all(|p| !references.contains(&p.subject.reference))
    );
    assert!(matches!(
        reports
            .analysis(
                actor,
                again.id,
                reporting::Filter {
                    participant: Some(active.reference.clone()),
                    ..filter()
                },
            )
            .await,
        Err(Error::NotFound(_))
    ));
    // References are stable across reads.
    let (reread, _) = pseudonymous(reports.analysis(actor, created.id, filter()).await.unwrap());
    assert!(reread.iter().any(|p| p.subject == active));

    // An identified campaign from the same audience refuses pseudonymous selectors and columns.
    input.name = "Identified reporting".into();
    input.reporting = Mode::Identified;
    let identified = campaigns.create(actor, input, now).await.unwrap();
    for probe in [
        reporting::Filter {
            participant: Some(active.reference.clone()),
            ..filter()
        },
        reporting::Filter {
            sort: Some(RecipientSort::Participant),
            ..filter()
        },
    ] {
        assert!(matches!(
            reports.analysis(actor, identified.id, probe).await,
            Err(Error::Invalid(_))
        ));
    }
    let named = reports
        .analysis(actor, identified.id, filter())
        .await
        .unwrap();
    assert!(
        named
            .rows
            .identified()
            .unwrap()
            .0
            .iter()
            .any(|r| r.subject.email == MARKERS[0]),
        "identified reporting keeps identity"
    );

    // A corrupt stored reference fails explicitly instead of falling back to identity.
    inspect
        .execute(&format!(
            "UPDATE ruphish_participants SET reference='{}' WHERE campaign_id={} AND reference='{}'",
            "Z".repeat(32),
            again.id,
            fresh[0].subject.reference.as_str()
        ))
        .await;
    assert!(matches!(
        reports.analysis(actor, again.id, filter()).await,
        Err(Error::Internal)
    ));

    for id in [created.id, again.id, identified.id] {
        campaigns.delete(actor, id).await.unwrap();
    }
    db.resources()
        .delete(
            actor,
            Kind::Group,
            group.id,
            Some(group.revision.to_string()),
        )
        .await
        .unwrap();
}
