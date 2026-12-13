-- Ruphish 0.2.0. The provider event writer owns the webhook outbox, as on MySQL and
-- PostgreSQL, and campaign participants separate reporting identity from recipients.

DROP TRIGGER ruphish_event_insert;
DROP TRIGGER ruphish_event_delete;

ALTER TABLE ruphish_campaign_policy ADD COLUMN reporting_mode TEXT NOT NULL DEFAULT 'identified' CHECK (reporting_mode IN ('identified', 'pseudonymous'));
ALTER TABLE events ADD COLUMN participant_id INTEGER;

CREATE TABLE ruphish_participants (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  campaign_id INTEGER NOT NULL,
  reference TEXT NOT NULL CHECK (length(reference) = 32),
  UNIQUE (campaign_id, reference)
);

CREATE TABLE ruphish_participant_recipients (
  participant_id INTEGER PRIMARY KEY,
  result_id INTEGER NOT NULL UNIQUE
);

CREATE TABLE ruphish_participant_receipts (
  participant_id INTEGER NOT NULL,
  request_id TEXT NOT NULL,
  event_id BIGINT,
  PRIMARY KEY (participant_id, request_id)
);

CREATE INDEX ruphish_events_participant ON events (participant_id, id);
CREATE UNIQUE INDEX ruphish_events_participant_create_key ON events (campaign_id, participant_id, create_key);

-- A legacy event whose address matched no single recipient keeps that address as its only
-- identity. Recipient events are identified through their participant instead.
CREATE TABLE ruphish_legacy_event_attributions (
  event_id INTEGER PRIMARY KEY,
  email VARCHAR(255) NOT NULL CHECK (email <> '')
);

-- Event identity is resolved only here: a recipient through its participant link, and the
-- address of a legacy event that matched no single recipient through its attribution row.
DROP VIEW event_history;
CREATE VIEW event_history AS SELECT
  e.id,
  e.campaign_id,
  COALESCE(r.email, a.email, '') AS email,
  e.time,
  CASE e.kind
    WHEN 'campaign_created' THEN 'Campaign Created'
    WHEN 'email_sent' THEN 'Email Sent'
    WHEN 'email_error' THEN 'Error Sending Email'
    WHEN 'email_opened' THEN 'Email Opened'
    WHEN 'link_clicked' THEN 'Clicked Link'
    WHEN 'form_submitted' THEN 'Submitted Data'
    WHEN 'email_reported' THEN 'Email Reported'
    WHEN 'delivery_reconciled' THEN 'Delivery reconciled'
    ELSE e.kind
  END AS message,
  e.metadata AS details,
  l.result_id AS recipient_id,
  e.participant_id,
  e.source,
  e.edited,
  e.revision,
  e.client
FROM events e
LEFT JOIN ruphish_participant_recipients l ON l.participant_id = e.participant_id
LEFT JOIN results r ON r.id = l.result_id
LEFT JOIN ruphish_legacy_event_attributions a ON a.event_id = e.id;

-- Existing recipients become participants of their identified campaigns, allocated in a
-- random order per campaign. Each participant is first keyed by its recipient row to create
-- the association, then receives its random reference in this same transaction, so no
-- derived reference is ever committed. No temporary table or extra privilege is needed.
INSERT INTO ruphish_participants (campaign_id, reference)
SELECT campaign_id, printf('%032x', id)
FROM results
WHERE campaign_id IS NOT NULL
ORDER BY campaign_id, random();

INSERT INTO ruphish_participant_recipients (participant_id, result_id)
SELECT p.id, r.id
FROM results r
JOIN ruphish_participants p ON p.campaign_id = r.campaign_id AND p.reference = printf('%032x', r.id);

UPDATE ruphish_participants SET reference = lower(hex(randomblob(16)));

-- An event resolves to the participant of its recipient only within its own campaign. An
-- event whose recipient belongs to another campaign keeps its stored address as a legacy
-- attribution instead of taking that campaign's identity.
UPDATE events SET participant_id = (
  SELECT l.participant_id
  FROM ruphish_participant_recipients l
  JOIN ruphish_participants p ON p.id = l.participant_id
  WHERE l.result_id = events.recipient_id AND p.campaign_id = events.campaign_id)
WHERE recipient_id IS NOT NULL;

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
  COALESCE(unixepoch(r.send_date), -62135596800)
FROM results r
WHERE r.campaign_id IS NOT NULL AND NOT EXISTS (SELECT 1 FROM ruphish_delivery d WHERE d.result_id = r.id);

-- Participants, events and deliveries are now the only identity, engagement and delivery
-- authorities, so the copies they replace are removed with their indexes.
DROP INDEX events_create_key;
DROP INDEX events_recipient_identity;
DROP INDEX ruphish_events_recipient;
ALTER TABLE events DROP COLUMN email;
ALTER TABLE events DROP COLUMN recipient_id;
ALTER TABLE results DROP COLUMN status;
ALTER TABLE results DROP COLUMN reported;
ALTER TABLE results DROP COLUMN send_date;
ALTER TABLE results DROP COLUMN modified_date;
ALTER TABLE results DROP COLUMN ip;
ALTER TABLE results DROP COLUMN latitude;
ALTER TABLE results DROP COLUMN longitude;
DROP TABLE ruphish_event_receipts;
