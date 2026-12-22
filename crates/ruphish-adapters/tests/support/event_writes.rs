//! Every event writer persists the same observable record and publishes it to the webhook outbox.
use super::query_work::Inspector;
use super::*;
use ruphish_application::integrations::WebhookEdit;
use ruphish_domain::campaign::{DeliveryFailure, FailureKind, Stage};
use ruphish_domain::events::client_info::{Browser, Device, Info, OperatingSystem};
use ruphish_domain::reporting::{Mode, Source};

/// One persisted event as readers observe it through the campaign and reporting facades.
#[derive(Debug, PartialEq)]
struct Written {
    message: String,
    email: String,
    recipient: Option<i64>,
    details: String,
    source: Source,
    client: Option<Info>,
}

pub(super) async fn exercise(
    db: &Database,
    inspect: &mut Inspector,
    actor: auth::Identity,
    mut input: campaign::Create,
    now: i64,
) {
    input.name = "Event writers".into();
    input.idempotency = None;
    let settings = db.settings().get(actor).await.unwrap();
    let restored = settings.policy.clone();
    let mut enabled = settings.policy;
    enabled.webhooks_enabled = true;
    let enabled = db
        .settings()
        .save(actor, settings.revision, enabled, now)
        .await
        .unwrap();
    let integrations = db.integrations();
    // A denied destination records one attempt per published event without network access.
    let hook = integrations
        .save_webhook(
            actor,
            None,
            WebhookEdit {
                name: "Event writer outbox".into(),
                url: "https://169.254.169.254/event-writers".into(),
                secret: Some("event-writer-secret".into()),
                active: true,
                revision: None,
            },
        )
        .await
        .unwrap();

    let campaigns = db.campaigns();
    let mut pseudonymous = input.clone();
    let created = campaigns.create(actor, input, now).await.unwrap();
    assert_eq!(created.audience.mode(), Mode::Identified);
    let recipient = &created.results()[0];
    let address = recipient.recipient.email.clone();
    // Status and dates are derived from the delivery and the recipient's events at each step.
    let (campaign_id, recipient_id) = (created.id, recipient.id);
    let progress = |at: i64| {
        let campaigns = &campaigns;
        async move {
            let read = campaigns.get(actor, campaign_id).await.unwrap();
            let p = &read.progress(at)[&recipient_id];
            (p.status, p.send_date, p.modified_date)
        }
    };
    assert_eq!(created.progress(now - 1)[&recipient.id].status, "Scheduled");
    assert_eq!(
        created.progress(now)[&recipient.id].modified_date,
        Some(
            ruphish_application::datetime::parse_stored(&created.created)
                .unwrap()
                .as_second()
        ),
        "a recipient without events was last changed at campaign creation"
    );

    let permanent = campaigns.claim(now).await.unwrap().unwrap();
    assert_eq!(permanent.campaign_id, created.id);
    assert!(campaigns.arm(&permanent, now).await.unwrap());
    campaigns
        .finish(
            &permanent,
            Err(DeliveryFailure::new(
                FailureKind::Permanent,
                Stage::Envelope,
                Some(550),
            )),
            now,
        )
        .await
        .unwrap();
    assert_eq!(progress(now).await, ("Error", now, Some(now)));
    let failed = campaigns
        .deliveries(actor, created.id, 0, 50)
        .await
        .unwrap();
    campaigns
        .resolve(
            actor,
            created.id,
            recipient.id,
            failed.items[0].generation,
            "retry",
            now + 1,
        )
        .await
        .unwrap();
    assert_eq!(progress(now + 1).await, ("Sending", now + 1, Some(now + 1)));
    let lost = campaigns.claim(now + 1).await.unwrap().unwrap();
    assert_eq!(lost.campaign_id, created.id);
    assert!(campaigns.arm(&lost, now + 1).await.unwrap());
    assert!(
        campaigns.claim(now + 1202).await.unwrap().is_none(),
        "an expired submission is recorded as uncertain, never resent"
    );
    let uncertain = campaigns
        .deliveries(actor, created.id, 0, 50)
        .await
        .unwrap();
    assert_eq!(uncertain.items[0].state.as_str(), "unknown");
    assert_eq!(
        progress(now + 1202).await,
        ("Error", now + 1, Some(now + 1202)),
        "an uncertain outcome keeps its due time and is recorded when the lease expires"
    );
    campaigns
        .resolve(
            actor,
            created.id,
            recipient.id,
            uncertain.items[0].generation,
            "confirm_accepted",
            now + 1203,
        )
        .await
        .unwrap();
    assert_eq!(
        progress(now + 1203).await,
        ("Email Sent", now + 1203, Some(now + 1203))
    );

    let desktop = Info {
        browser: Browser::Firefox,
        os: OperatingSystem::Linux,
        device: Device::Desktop,
    };
    let phone = Info {
        browser: Browser::Safari,
        os: OperatingSystem::Ios,
        device: Device::Mobile,
    };
    let submission = || interactions::Action::Submit {
        client: phone,
        event_id: "e".repeat(32),
        password_present: true,
    };
    for action in [
        interactions::Action::Open,
        interactions::Action::View { client: desktop },
        submission(),
        submission(),
        interactions::Action::Report,
    ] {
        db.interactions()
            .interact(
                "https://training.example.test",
                &recipient.rid,
                action,
                now + 1204,
            )
            .await
            .unwrap();
    }
    let observed = campaigns.get(actor, created.id).await.unwrap();
    let opened = observed
        .events()
        .iter()
        .find(|e| e.message == "Email Opened")
        .unwrap();
    let participant = identified::participant(&*campaigns, actor, created.id, recipient.id).await;
    let added = campaigns
        .change_event(
            actor,
            created.id,
            &participant,
            ruphish_domain::events::edit::Change {
                request_id: "event-writer-operator".into(),
                event_id: None,
                revision: 0,
                action: ruphish_domain::events::edit::Action::Add,
                value: Some(ruphish_domain::events::edit::Value {
                    time: opened.time.clone(),
                    kind: ruphish_domain::events::Kind::EmailOpened,
                    presence: Default::default(),
                }),
            },
            now + 1205,
        )
        .await
        .unwrap();

    let saved = campaigns.get(actor, created.id).await.unwrap();
    let analysis = db
        .reporting()
        .analysis(
            actor,
            created.id,
            reporting::Filter {
                limit: 200,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let source = |id: i64| {
        analysis
            .rows
            .identified()
            .unwrap()
            .1
            .iter()
            .find(|e| e.id == id)
            .unwrap()
            .source
    };
    let written: Vec<Written> = saved
        .events()
        .iter()
        .map(|e| Written {
            message: e.message.clone(),
            email: e.email.clone(),
            recipient: e.recipient_id,
            details: e.details.clone(),
            source: source(e.id),
            client: e.client,
        })
        .collect();
    let event = |message: &str, details: &str, source: Source, client: Option<Info>| Written {
        message: message.into(),
        email: address.clone(),
        recipient: Some(recipient.id),
        details: details.into(),
        source,
        client,
    };
    let reconciled = |action: &str| format!(r#"{{"action":"{action}","actor":{}}}"#, actor.id);
    assert_eq!(
        written,
        [
            Written {
                message: "Campaign Created".into(),
                email: String::new(),
                recipient: None,
                details: String::new(),
                source: Source::Application,
                client: None,
            },
            event(
                "Error Sending Email",
                r#"{"code":"smtp_permanent_rejection"}"#,
                Source::Application,
                None
            ),
            event(
                "Delivery reconciled",
                &reconciled("retry"),
                Source::Application,
                None
            ),
            event(
                "Error Sending Email",
                r#"{"code":"delivery_outcome_unknown"}"#,
                Source::Application,
                None
            ),
            event(
                "Email Sent",
                &reconciled("confirm_accepted"),
                Source::Application,
                None
            ),
            event(
                "Delivery reconciled",
                &reconciled("confirm_accepted"),
                Source::Application,
                None
            ),
            event("Email Opened", "", Source::Public, None),
            event("Clicked Link", "", Source::Public, Some(desktop)),
            event(
                "Submitted Data",
                r#"{"password_present":true}"#,
                Source::Public,
                Some(phone)
            ),
            event("Email Reported", "", Source::Public, None),
            event("Email Opened", "", Source::Operator, None),
        ],
        "each writer stores its kind, recipient address, closed metadata, provenance and request categories"
    );
    assert_eq!(saved.events().last().unwrap().id, added.id);
    events_reference_participants(
        inspect,
        created.id,
        i64::try_from(saved.events().len() - 1).unwrap(),
        1,
    )
    .await;

    // Drain the outbox: denied deliveries reschedule, so each job is attempted once here.
    let mut attempts = Vec::new();
    for _ in 0..saved.events().len() {
        integrations.deliver_webhooks().await.unwrap();
        attempts = integrations.webhook(actor, hook.id).await.unwrap().history;
    }
    let mut delivered: Vec<i64> = attempts.iter().filter_map(|run| run.event_id).collect();
    delivered.sort_unstable();
    let published: Vec<i64> = saved
        .events()
        .iter()
        .filter(|e| source(e.id) != Source::Operator)
        .map(|e| e.id)
        .collect();
    assert_eq!(
        delivered, published,
        "every application and participant event is published exactly once; operator additions are not"
    );

    // Events are the only engagement authority: removing the report event removes the
    // report everywhere.
    let reported =
        |campaign: &campaign::Campaign| campaign.progress(now)[&recipient.id].evidence.reported;
    assert!(reported(&saved));
    let report = saved
        .events()
        .iter()
        .find(|e| e.message == "Email Reported")
        .unwrap();
    campaigns
        .change_event(
            actor,
            created.id,
            &participant,
            ruphish_domain::events::edit::Change {
                request_id: "event-writer-retract-report".into(),
                event_id: Some(report.id),
                revision: 0,
                action: ruphish_domain::events::edit::Action::Delete,
                value: None,
            },
            now + 1206,
        )
        .await
        .unwrap();
    let retracted = campaigns.get(actor, created.id).await.unwrap();
    assert!(!reported(&retracted));
    assert_eq!(
        retracted.progress(now + 1206)[&recipient.id].status,
        "Submitted Data",
        "recorded engagement outranks the accepted delivery"
    );
    assert_eq!(campaign::progression(&retracted.progress(now + 1206))[4], 0);
    let analysis = db
        .reporting()
        .analysis(
            actor,
            created.id,
            reporting::Filter {
                limit: 200,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(analysis.unique[4], 0);
    assert_eq!(
        analysis
            .rows
            .identified()
            .unwrap()
            .0
            .iter()
            .find(|r| r.subject.id == recipient.id)
            .unwrap()
            .counts[4],
        0
    );

    campaigns.delete(actor, created.id).await.unwrap();

    // The mode is fixed with the audience and read back with the campaign.
    pseudonymous.name = "Pseudonymous reporting".into();
    pseudonymous.reporting = Mode::Pseudonymous;
    let launched = campaigns.create(actor, pseudonymous, now).await.unwrap();
    assert_eq!(launched.audience.mode(), Mode::Pseudonymous);
    assert_eq!(
        campaigns
            .get(actor, launched.id)
            .await
            .unwrap()
            .audience
            .mode(),
        Mode::Pseudonymous
    );
    let delivery = campaigns
        .deliveries(actor, launched.id, 0, 1)
        .await
        .unwrap();
    for action in [interactions::Action::Open, submission(), submission()] {
        db.interactions()
            .interact(
                "https://training.example.test",
                &delivery.items[0].rid,
                action,
                now + 1207,
            )
            .await
            .unwrap();
    }
    events_reference_participants(inspect, launched.id, 2, 1).await;
    campaigns.delete(actor, launched.id).await.unwrap();

    let hook = integrations.webhook(actor, hook.id).await.unwrap();
    integrations
        .delete_webhook(actor, hook.id, Some(hook.revision))
        .await
        .unwrap();
    db.settings()
        .save(actor, enabled.revision, restored, now)
        .await
        .unwrap();
}

/// The campaign's recipient events reference its participants, and repeated submissions
/// keep one receipt each.
async fn events_reference_participants(
    inspect: &mut Inspector,
    campaign: i64,
    participant_events: i64,
    receipts: i64,
) {
    for (guarantee, sql, expected) in [
        (
            "recipient events reference a participant of the campaign",
            format!(
                "SELECT count(*) FROM events e JOIN ruphish_participants p ON p.id=e.participant_id AND p.campaign_id=e.campaign_id WHERE e.campaign_id={campaign}"
            ),
            participant_events,
        ),
        (
            "each submission request is received once, by the participant",
            format!(
                "SELECT count(*) FROM ruphish_participant_receipts r JOIN events e ON e.id=r.event_id AND e.participant_id=r.participant_id WHERE e.campaign_id={campaign} AND e.kind='form_submitted'"
            ),
            receipts,
        ),
    ] {
        assert_eq!(inspect.scalar(&sql).await, expected, "{guarantee}");
    }
}
