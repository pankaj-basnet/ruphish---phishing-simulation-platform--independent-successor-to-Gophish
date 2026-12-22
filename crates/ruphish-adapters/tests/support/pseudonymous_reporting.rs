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

/// A CSV download as parsed rows, header first.
async fn csv_rows(
    db: &Database,
    actor: auth::Identity,
    campaign: i64,
    filter: reporting::Filter,
    scope: &str,
) -> Vec<Vec<String>> {
    let download = db
        .reporting()
        .export(actor, campaign, filter, "csv", scope)
        .await
        .unwrap();
    csv::ReaderBuilder::new()
        .has_headers(false)
        .from_reader(download.bytes.as_slice())
        .records()
        .map(|row| row.unwrap().iter().map(str::to_owned).collect())
        .collect()
}

/// Every part of a complete Excel download, by its path in the archive.
async fn workbook(
    db: &Database,
    actor: auth::Identity,
    campaign: i64,
    filter: reporting::Filter,
) -> std::collections::BTreeMap<String, String> {
    let download = db
        .reporting()
        .export(actor, campaign, filter, "xlsx", "all")
        .await
        .unwrap();
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(download.bytes)).unwrap();
    let mut parts = std::collections::BTreeMap::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let name = entry.name().unwrap().to_string();
        let mut content = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut content).unwrap();
        parts.insert(name, String::from_utf8(content).unwrap());
    }
    parts
}

/// Downloads of the campaign that ran `journey` carry its whole report by pseudonym only.
async fn exports(
    db: &Database,
    actor: auth::Identity,
    delivery: &campaign::DeliveryView,
    active: &reporting::Pseudonym,
    references: &[reporting::ParticipantReference],
) {
    let id = delivery.campaign.id;
    let assert_anonymous = |case: &str, content: &str| {
        for marker in MARKERS
            .into_iter()
            .chain(["identity-marker.test", "firefox", "Firefox"])
            .chain(delivery.items.iter().map(|row| row.rid.as_str()))
        {
            assert!(!content.contains(marker), "{marker} in {case}: {content}");
        }
    };

    // One row per participant with its delivery state and counts.
    let rows = csv_rows(db, actor, id, filter(), "recipients").await;
    assert_anonymous("participants", &format!("{rows:?}"));
    assert_eq!(
        rows[0],
        [
            "Participant",
            "Participant reference",
            "Delivery",
            "Accepted events",
            "Open events",
            "Click events",
            "Submission events",
            "Report events",
            "Send Date (UTC)",
            "Modified Date (UTC)",
        ]
    );
    assert_eq!(
        rows[1..].iter().map(|row| &row[0]).collect::<Vec<_>>(),
        [
            "participant-1@pseudonymous.invalid",
            "participant-2@pseudonymous.invalid",
            "participant-3@pseudonymous.invalid"
        ]
    );
    let row = rows.iter().find(|row| row[1] == active.reference.as_str());
    let row = row.expect("the participant with every observation");
    assert_eq!(row[0], active.label());
    assert_eq!(row[2..8], ["accepted", "1", "1", "1", "1", "1"]);
    assert!(row[8].ends_with('Z') && row[9].ends_with('Z'));
    assert_eq!(rows.iter().filter(|row| row[2] == "failed").count(), 1);
    let reversed = reporting::Filter {
        order: SortDirection::Desc,
        // Downloads hold every matching row, not the requested page.
        limit: 1,
        ..filter()
    };
    let reversed = csv_rows(db, actor, id, reversed, "recipients").await;
    assert_eq!(reversed.len(), 4);
    assert_eq!(reversed[1], rows[3]);

    // One row per event, including delivery events, each naming its participant.
    let rows = csv_rows(db, actor, id, filter(), "events").await;
    assert_anonymous("events", &format!("{rows:?}"));
    assert_eq!(
        rows[0],
        [
            "Event ID",
            "Participant",
            "Participant reference",
            "Time (UTC)",
            "Event",
            "Source",
            "Password present",
            "Edited",
        ]
    );
    let kinds = |rows: &[Vec<String>], kind: &str| rows.iter().filter(|row| row[4] == kind).count();
    for (kind, count) in [
        ("Email Sent", 2),
        ("Email Opened", 2),
        ("Clicked Link", 1),
        ("Submitted Data", 1),
        ("Email Reported", 1),
    ] {
        assert_eq!(kinds(&rows, kind), count, "{kind}");
    }
    assert!(
        rows.iter()
            .any(|row| row[1].is_empty() && row[2].is_empty()),
        "campaign-wide events name no participant"
    );

    // One participant's history, and a selection of several.
    let history = reporting::Filter {
        participant: Some(active.reference.clone()),
        ..filter()
    };
    let history = csv_rows(db, actor, id, history, "events").await;
    assert_eq!(history.len(), 6, "a header and five observations");
    assert!(
        history[1..]
            .iter()
            .all(|row| row[1] == active.label() && row[2] == active.reference.as_str())
    );
    let several = reporting::Filter {
        participants: references[..2].to_vec(),
        ..filter()
    };
    let several_rows = csv_rows(db, actor, id, several.clone(), "recipients").await;
    assert_eq!(several_rows.len(), 3);

    // The workbook holds the same data; its other parts and metadata reveal nothing either.
    let parts = workbook(db, actor, id, several).await;
    for (name, content) in &parts {
        assert_anonymous(name, content);
        assert!(!content.contains("<t>Email</t>") && !content.contains("Recipient"));
    }
    for sheet in ["Summary", "Participants", "Events"] {
        assert!(parts["xl/workbook.xml"].contains(&format!("name=\"{sheet}\"")));
    }
    assert!(parts["xl/worksheets/sheet1.xml"].contains(&format!(
        "<t>{},{}</t>",
        references[0].as_str(),
        references[1].as_str()
    )));
    for sheet in ["sheet2", "sheet3"] {
        let content = &parts[&format!("xl/worksheets/{sheet}.xml")];
        assert!(content.contains(references[0].as_str()), "{sheet}");
        assert!(!content.contains(references[2].as_str()), "{sheet}");
    }
    let formula = reporting::Filter {
        search: "=1+1".into(),
        ..filter()
    };
    let parts = workbook(db, actor, id, formula).await;
    assert!(parts["xl/worksheets/sheet1.xml"].contains("<t>=1+1</t>"));
    assert!(parts.values().all(|content| !content.contains("<f>")));

    // Adversarial: identity neither finds nor selects rows to download.
    for marker in MARKERS {
        let probe = reporting::Filter {
            search: marker.into(),
            ..filter()
        };
        for scope in ["recipients", "events"] {
            let rows = csv_rows(db, actor, id, probe.clone(), scope).await;
            assert_eq!(rows.len(), 1, "{marker} in {scope}");
        }
    }
    let audience_row = delivery.items[0].id;
    for probe in [
        reporting::Filter {
            recipient: Some(audience_row),
            ..filter()
        },
        reporting::Filter {
            recipients: vec![audience_row],
            ..filter()
        },
        reporting::Filter {
            sort: Some(RecipientSort::Email),
            ..filter()
        },
    ] {
        assert!(matches!(
            db.reporting()
                .export(actor, id, probe, "csv", "recipients")
                .await,
            Err(Error::Invalid(_))
        ));
    }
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
    exports(db, actor, &delivery, &active, &references).await;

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

    let named = csv_rows(db, actor, identified.id, filter(), "recipients").await;
    assert_eq!(named[0][1], "Email");
    assert!(
        named[1..].iter().any(|row| row[1] == MARKERS[0]),
        "identified exports keep identity"
    );

    // A reference that reads as a number stays the exact text it is.
    let digits = "1".repeat(32);
    let reference = |to: &str, from: &str| {
        format!(
            "UPDATE ruphish_participants SET reference='{to}' WHERE campaign_id={} AND reference='{from}'",
            again.id
        )
    };
    inspect
        .execute(&reference(&digits, fresh[0].subject.reference.as_str()))
        .await;
    let sheets = workbook(db, actor, again.id, filter()).await;
    assert!(
        sheets["xl/worksheets/sheet2.xml"].contains(&format!("<t>{digits}</t>")),
        "a numeric reference must not lose digits in a number cell"
    );

    // A corrupt stored reference fails explicitly instead of falling back to identity.
    inspect.execute(&reference(&"Z".repeat(32), &digits)).await;
    assert!(matches!(
        reports.analysis(actor, again.id, filter()).await,
        Err(Error::Internal)
    ));
    for (format, scope) in [("csv", "recipients"), ("xlsx", "all")] {
        assert!(
            matches!(
                reports
                    .export(actor, again.id, filter(), format, scope)
                    .await,
                Err(Error::Internal)
            ),
            "{format} {scope}"
        );
    }

    // The input bound applies to pseudonymous snapshots as well.
    if matches!(inspect, Inspector::Sqlite(_)) {
        inspect
            .execute(&format!(
                "UPDATE events SET metadata=json_object('padding',printf('%.*c',{},'x')) WHERE id=(SELECT min(id) FROM events WHERE campaign_id={})",
                33 * 1024 * 1024,
                created.id
            ))
            .await;
        assert!(matches!(
            reports
                .export(actor, created.id, filter(), "csv", "events")
                .await,
            Err(Error::Invalid(message)) if message.contains("32 MiB")
        ));
    }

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
