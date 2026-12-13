-- Ruphish 0.2.0. Campaign participants separate reporting identity from recipients.
-- The data of migration 2, committed together with its history row. The schema steps that
-- precede it and the removal steps that follow it are declared in
-- src/database/mysql/startup/forward.rs, because MySQL commits each DDL statement implicitly.

-- Existing recipients become participants of their identified campaigns, allocated in a
-- random order per campaign. Each participant is first keyed by its recipient row to create
-- the association, then receives its random reference in this same transaction, so no
-- derived reference is ever committed. No temporary table or extra privilege is needed.
INSERT INTO ruphish_participants (campaign_id, reference)
SELECT campaign_id, LPAD(HEX(id), 32, '0')
FROM results
WHERE campaign_id IS NOT NULL
ORDER BY campaign_id, RAND();

INSERT INTO ruphish_participant_recipients (participant_id, result_id)
SELECT p.id, r.id
FROM results r
JOIN ruphish_participants p ON p.campaign_id = r.campaign_id AND p.reference = LPAD(HEX(r.id), 32, '0');

UPDATE ruphish_participants SET reference = LOWER(HEX(RANDOM_BYTES(16)));

-- An event resolves to the participant of its recipient only within its own campaign. An
-- event whose recipient belongs to another campaign keeps its stored address as a legacy
-- attribution instead of taking that campaign's identity.
UPDATE events e
JOIN ruphish_participant_recipients l ON l.result_id = e.recipient_id
JOIN ruphish_participants p ON p.id = l.participant_id AND p.campaign_id = e.campaign_id
SET e.participant_id = l.participant_id;

INSERT INTO ruphish_legacy_event_attributions (event_id, email)
SELECT id, email
FROM events
WHERE participant_id IS NULL AND email <> '';

-- Submission receipts deduplicate per participant, so they never reference an audience row.
-- A receipt keeps its event only when that event resolved to the same participant.
INSERT INTO ruphish_participant_receipts (participant_id, request_id, event_id)
SELECT l.participant_id, r.request_id,
  CASE WHEN EXISTS (SELECT 1 FROM events e WHERE e.id = r.event_id AND e.participant_id = l.participant_id) THEN r.event_id END
FROM ruphish_event_receipts r
JOIN ruphish_participant_recipients l ON l.result_id = r.result_id;

-- Every recipient's delivery state is owned by ruphish_delivery. A recipient imported without
-- queued work receives the outcome its stored status records: accepted once sent or engaged,
-- failed after an error, and otherwise cancelled unsent work. Its due time is the stored send
-- date, or Go zero time when none is valid.
INSERT INTO ruphish_delivery (result_id, campaign_id, state, due)
SELECT r.id, r.campaign_id,
  CASE
    WHEN r.status IN ('Email Sent', 'Email Opened', 'Clicked Link', 'Submitted Data') THEN 'accepted'
    WHEN r.status = 'Error' THEN 'failed'
    ELSE 'cancelled'
  END,
  COALESCE(CASE WHEN r.send_date REGEXP '^[0-9]{4}-(0[1-9]|1[0-2])-(0[1-9]|[12][0-9]|3[01])[T ]([01][0-9]|2[0-3]):[0-5][0-9]:[0-5][0-9]' THEN TIMESTAMPDIFF(SECOND, '1970-01-01 00:00:00', STR_TO_DATE(REPLACE(LEFT(r.send_date, 19), 'T', ' '), '%Y-%m-%d %H:%i:%s')) END, -62135596800)
FROM results r
WHERE r.campaign_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM ruphish_delivery d WHERE d.result_id = r.id);
