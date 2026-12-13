//! Participant allocation and event identity invariants each provider keeps after real launch, event,
//! edit, recovery and deletion workflows.
use super::query_work::Inspector;
use ruphish_domain::reporting::ParticipantReference;

/// Assert the stored participant model; return references in allocation order.
pub(super) async fn invariants(inspect: &mut Inspector) -> Vec<String> {
    for (guarantee, violations) in [
        (
            "every audience row has exactly one participant in its own campaign",
            "SELECT count(*) FROM results r WHERE r.campaign_id IS NOT NULL AND (SELECT count(*) FROM ruphish_participant_recipients l JOIN ruphish_participants p ON p.id=l.participant_id WHERE l.result_id=r.id AND p.campaign_id=r.campaign_id)<>1",
        ),
        (
            "every participant is associated with exactly one existing audience row",
            "SELECT count(*) FROM ruphish_participants p WHERE (SELECT count(*) FROM ruphish_participant_recipients l JOIN results r ON r.id=l.result_id WHERE l.participant_id=p.id)<>1",
        ),
        (
            "associations reference existing participants",
            "SELECT count(*) FROM ruphish_participant_recipients l WHERE NOT EXISTS(SELECT 1 FROM ruphish_participants p WHERE p.id=l.participant_id)",
        ),
        (
            "campaign deletion removes participants",
            "SELECT count(*) FROM ruphish_participants p WHERE NOT EXISTS(SELECT 1 FROM campaigns c WHERE c.id=p.campaign_id)",
        ),
        (
            "events reference a participant of their own campaign",
            "SELECT count(*) FROM events e WHERE e.participant_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM ruphish_participants p WHERE p.id=e.participant_id AND p.campaign_id=e.campaign_id)",
        ),
        (
            "campaign-wide events reference no participant",
            "SELECT count(*) FROM events WHERE kind='campaign_created' AND participant_id IS NOT NULL",
        ),
        (
            "every recorded receipt references an event of its participant",
            "SELECT count(*) FROM ruphish_participant_receipts r WHERE r.event_id IS NOT NULL AND NOT EXISTS(SELECT 1 FROM events e WHERE e.id=r.event_id AND e.participant_id=r.participant_id)",
        ),
        (
            "receipts belong to existing participants",
            "SELECT count(*) FROM ruphish_participant_receipts r WHERE NOT EXISTS(SELECT 1 FROM ruphish_participants p WHERE p.id=r.participant_id)",
        ),
        (
            "only events without a participant carry a legacy attribution",
            "SELECT count(*) FROM ruphish_legacy_event_attributions a JOIN events e ON e.id=a.event_id WHERE e.participant_id IS NOT NULL",
        ),
        (
            "event deletion removes its legacy attribution",
            "SELECT count(*) FROM ruphish_legacy_event_attributions a WHERE NOT EXISTS(SELECT 1 FROM events e WHERE e.id=a.event_id)",
        ),
        (
            "references are unique within a campaign",
            "SELECT count(*) FROM ruphish_participants a JOIN ruphish_participants b ON b.campaign_id=a.campaign_id AND b.reference=a.reference AND b.id<>a.id",
        ),
    ] {
        assert_eq!(inspect.scalar(violations).await, 0, "{guarantee}");
    }
    let references = inspect
        .texts("SELECT reference FROM ruphish_participants ORDER BY id")
        .await;
    assert!(!references.is_empty(), "workflows allocate participants");
    for reference in &references {
        assert!(
            ParticipantReference::parse(reference).is_some(),
            "{reference} is a canonical reference"
        );
    }
    references
}
