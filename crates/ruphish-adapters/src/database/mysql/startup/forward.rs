//! MySQL forward migrations as explicit steps with a durable progress marker.
//!
//! MySQL commits each DDL statement implicitly, so a forward migration cannot be one
//! transaction. Each migration declares its schema steps, its transactional data and its
//! removal steps, and every DDL step names the objects it creates or removes, so resuming
//! never infers an object from SQL text.

/// A schema object a DDL step creates or removes.
#[derive(Clone, Copy)]
pub(super) enum Object {
    Table(&'static str),
    Column(&'static str, &'static str),
    Index(&'static str, &'static str),
}

/// What a DDL step does to its objects. A step is one statement, which MySQL applies as a
/// whole, so its objects are found either all present or all absent.
pub(super) enum Effect {
    /// Creates the objects; skipped when resuming finds them present.
    Create(&'static [Object]),
    /// Replaces a view; repeating it is harmless.
    Replace,
    /// Removes the objects; skipped when resuming finds them absent.
    Remove(&'static [Object]),
}

/// One DDL statement and its effect.
pub(super) struct Step {
    pub(super) sql: &'static str,
    pub(super) effect: Effect,
}

/// A forward migration after the baseline.
pub(super) struct Forward {
    pub(super) version: i64,
    pub(super) description: &'static str,
    /// Applied before the data, while the progress marker is in its schema phase.
    pub(super) schema: &'static [Step],
    /// Committed in one transaction with the history row and the move to the removal phase.
    pub(super) data: &'static str,
    /// Superseded objects removed once the data no longer needs them.
    pub(super) removal: &'static [Step],
}

impl Forward {
    /// The text recorded by checksum: every step and the data, in order.
    pub(super) fn text(&self) -> String {
        let steps = |steps: &[Step]| {
            steps
                .iter()
                .map(|step| format!("{};\n", step.sql))
                .collect::<String>()
        };
        format!("{}{}{}", steps(self.schema), self.data, steps(self.removal))
    }

    /// Tables the migration creates.
    pub(super) fn created_tables(&self) -> impl Iterator<Item = &'static str> {
        tables(self.schema, |effect| match effect {
            Effect::Create(objects) => objects,
            _ => &[],
        })
    }

    /// Tables the migration removes.
    pub(super) fn removed_tables(&self) -> impl Iterator<Item = &'static str> {
        tables(self.removal, |effect| match effect {
            Effect::Remove(objects) => objects,
            _ => &[],
        })
    }
}

fn tables(
    steps: &'static [Step],
    objects: fn(&'static Effect) -> &'static [Object],
) -> impl Iterator<Item = &'static str> {
    steps
        .iter()
        .flat_map(move |step| objects(&step.effect))
        .filter_map(|object| match object {
            Object::Table(name) => Some(*name),
            _ => None,
        })
}

/// Forward migrations in version order.
pub(super) const FORWARD: [Forward; 3] = [REPORTING_PARTICIPANTS, ADD_VIEWER_ROLE, PAUSE_SENDING];

const REPORTING_PARTICIPANTS: Forward = Forward {
    version: 2,
    description: "reporting participants",
    schema: &[
        Step {
            sql: "ALTER TABLE ruphish_campaign_policy ADD COLUMN reporting_mode VARCHAR(16) NOT NULL DEFAULT 'identified' CHECK (reporting_mode IN ('identified', 'pseudonymous'))",
            effect: Effect::Create(&[Object::Column("ruphish_campaign_policy", "reporting_mode")]),
        },
        Step {
            sql: "ALTER TABLE events ADD COLUMN participant_id BIGINT",
            effect: Effect::Create(&[Object::Column("events", "participant_id")]),
        },
        Step {
            sql: r#"CREATE TABLE ruphish_participants (
  id BIGINT NOT NULL AUTO_INCREMENT,
  campaign_id BIGINT NOT NULL,
  reference VARCHAR(32) NOT NULL,
  PRIMARY KEY (id),
  UNIQUE KEY participant_reference (campaign_id, reference),
  CHECK (CHAR_LENGTH(reference) = 32)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin"#,
            effect: Effect::Create(&[Object::Table("ruphish_participants")]),
        },
        Step {
            sql: r#"CREATE TABLE ruphish_participant_recipients (
  participant_id BIGINT NOT NULL,
  result_id BIGINT NOT NULL,
  PRIMARY KEY (participant_id),
  UNIQUE KEY participant_recipient (result_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin"#,
            effect: Effect::Create(&[Object::Table("ruphish_participant_recipients")]),
        },
        Step {
            sql: r#"CREATE TABLE ruphish_participant_receipts (
  participant_id BIGINT NOT NULL,
  request_id VARCHAR(255) NOT NULL,
  event_id BIGINT,
  PRIMARY KEY (participant_id, request_id)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin"#,
            effect: Effect::Create(&[Object::Table("ruphish_participant_receipts")]),
        },
        Step {
            sql: "CREATE INDEX ruphish_events_participant ON events (participant_id, id)",
            effect: Effect::Create(&[Object::Index("events", "ruphish_events_participant")]),
        },
        Step {
            sql: "CREATE UNIQUE INDEX ruphish_events_participant_create_key ON events (campaign_id, participant_id, create_key)",
            effect: Effect::Create(&[Object::Index(
                "events",
                "ruphish_events_participant_create_key",
            )]),
        },
        // A legacy event whose address matched no single recipient keeps that address as its
        // only identity. Recipient events are identified through their participant instead.
        Step {
            sql: r#"CREATE TABLE ruphish_legacy_event_attributions (
  event_id BIGINT NOT NULL,
  email VARCHAR(255) NOT NULL,
  PRIMARY KEY (event_id),
  CHECK (email <> '')
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin"#,
            effect: Effect::Create(&[Object::Table("ruphish_legacy_event_attributions")]),
        },
        // Event identity is resolved only here: a recipient through its participant link, and
        // the address of a legacy event that matched no single recipient through its attribution.
        Step {
            sql: r#"CREATE OR REPLACE VIEW event_history AS SELECT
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
LEFT JOIN ruphish_legacy_event_attributions a ON a.event_id = e.id"#,
            effect: Effect::Replace,
        },
    ],
    data: include_str!("../../../../migrations/mysql/2_reporting_participants.sql"),
    // Participants, events and deliveries are now the only identity, engagement and delivery
    // authorities, so the copies they replace are removed with their indexes.
    removal: &[
        Step {
            sql: "DROP INDEX events_create_key ON events",
            effect: Effect::Remove(&[Object::Index("events", "events_create_key")]),
        },
        Step {
            sql: "DROP INDEX events_recipient_identity ON events",
            effect: Effect::Remove(&[Object::Index("events", "events_recipient_identity")]),
        },
        Step {
            sql: "DROP INDEX events_1 ON events",
            effect: Effect::Remove(&[Object::Index("events", "events_1")]),
        },
        Step {
            sql: "ALTER TABLE events DROP COLUMN email, DROP COLUMN recipient_id",
            effect: Effect::Remove(&[
                Object::Column("events", "email"),
                Object::Column("events", "recipient_id"),
            ]),
        },
        Step {
            sql: "ALTER TABLE results DROP COLUMN status, DROP COLUMN reported, DROP COLUMN send_date, DROP COLUMN modified_date, DROP COLUMN ip, DROP COLUMN latitude, DROP COLUMN longitude",
            effect: Effect::Remove(&[
                Object::Column("results", "status"),
                Object::Column("results", "reported"),
                Object::Column("results", "send_date"),
                Object::Column("results", "modified_date"),
                Object::Column("results", "ip"),
                Object::Column("results", "latitude"),
                Object::Column("results", "longitude"),
            ]),
        },
        Step {
            sql: "DROP TABLE ruphish_event_receipts",
            effect: Effect::Remove(&[Object::Table("ruphish_event_receipts")]),
        },
    ],
};

const ADD_VIEWER_ROLE: Forward = Forward {
    version: 3,
    description: "add viewer role",
    schema: &[],
    data: include_str!("../../../../migrations/mysql/3_add_viewer_role.sql"),
    removal: &[],
};

const PAUSE_SENDING: Forward = Forward {
    version: 4,
    description: "pause sending",
    schema: &[
        // Campaign-owned sending hold (issues #117, #118). Absence of a row means
        // "resumed", so existing campaigns upgrade with no hold.
        Step {
            sql: r#"CREATE TABLE ruphish_sending_hold (
  campaign_id BIGINT NOT NULL,
  state VARCHAR(16) NOT NULL,
  sequence BIGINT NOT NULL,
  PRIMARY KEY (campaign_id),
  CONSTRAINT ruphish_sending_hold_state CHECK (state IN ('paused', 'resumed')),
  CONSTRAINT ruphish_sending_hold_sequence CHECK (sequence >= 0)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin"#,
            effect: Effect::Create(&[Object::Table("ruphish_sending_hold")]),
        },
        // Append-only control history, separate from `events` so pause/resume never
        // inflates recipient engagement metrics. Written atomically with the hold.
        Step {
            sql: r#"CREATE TABLE ruphish_sending_control_history (
  id BIGINT NOT NULL AUTO_INCREMENT,
  campaign_id BIGINT NOT NULL,
  actor BIGINT NOT NULL,
  state VARCHAR(16) NOT NULL,
  sequence BIGINT NOT NULL,
  `at` BIGINT NOT NULL,
  PRIMARY KEY (id),
  CONSTRAINT ruphish_sending_control_history_state CHECK (state IN ('paused', 'resumed')),
  CONSTRAINT ruphish_sending_control_history_sequence CHECK (sequence >= 0)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4 COLLATE=utf8mb4_0900_bin"#,
            effect: Effect::Create(&[Object::Table("ruphish_sending_control_history")]),
        },
        Step {
            sql: "CREATE INDEX ruphish_sending_control_history_campaign ON ruphish_sending_control_history (campaign_id, id DESC)",
            effect: Effect::Create(&[Object::Index(
                "ruphish_sending_control_history",
                "ruphish_sending_control_history_campaign",
            )]),
        },
        // A given (campaign, sequence) can only be recorded once, so a retried write
        // racing a concurrent one cannot double-append history for the same transition.
        Step {
            sql: "CREATE UNIQUE INDEX ruphish_sending_control_history_sequence ON ruphish_sending_control_history (campaign_id, sequence)",
            effect: Effect::Create(&[Object::Index(
                "ruphish_sending_control_history",
                "ruphish_sending_control_history_sequence",
            )]),
        },
    ],
    data: include_str!("../../../../migrations/mysql/4_pause_sending.sql"),
    removal: &[],
};

