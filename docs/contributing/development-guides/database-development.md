---
title: Database development
description: Change provider operations, add migrations, and preserve atomicity and recovery.
sidebar:
  order: 230
---

SQLite, MySQL, and PostgreSQL implement application-owned persistence interfaces. Concrete pools and SQL stay in `ruphish-adapters`; application code describes the operation and its outcomes. For installation configuration, use [database administration](../../administration/hosting-and-maintenance/databases/index.md).

## Change a provider operation

1. Find the existing application interface and equivalent provider implementations. Change the shared contract first if the operation's meaning changes.
2. Keep authorization, revision comparison, parent/child replacement, attribution, and related event/outbox writes in one atomic operation. An HTTP handler must not assemble a transaction from several independent writes. Persist campaign events only through the provider's `events::record` with a `database::events::NewEvent`; it owns the stored columns, closed metadata encoding, recipient validation, and webhook outbox; no provider enqueues or removes outbox rows through database triggers. Build a `NewEvent` through its constructors (`campaign_created`, `delivery`, `outcome_unknown`, `reconciliation`, `reported` and `interaction`), which decide each event's kind, metadata and provenance once for every provider. `database::participants::repository!` is the one implementation of each provider's `participants` module, and a participant's own request is recorded only through its `observe`, which owns receipt deduplication and the event capacity check; the caller holds the participant's serialization. Report recipient rows are projected once by `crate::reporting::recipient`; providers keep only their SQL and error classification. Launch allocates one participant per recipient through the provider's `participants::allocate` in the launch transaction, and `events::record` stores each recipient event with that participant alone, never the recipient's address or audience row, so a recipient without a participant cannot record events. Only `database::participants` resolves an audience row to its participant: an operation on a recipient calls the provider's `participants::resolve` (or `participants::subject` for an event) once and passes the typed `reporting::Participant` to every write it makes, including the `Subject` of a `NewEvent`; no other statement reads `ruphish_participant_recipients` except the `event_history` view and the pseudonymous reads described below. Allocation, resolution and event subjects take the distinct `reporting::CampaignId`, `RecipientId` and `ParticipantId` types, so the compiler rejects a recipient identity where a participant or campaign identity belongs; wrap a stored key where it is read and call `get` only to bind it. Submission receipts in `ruphish_participant_receipts` deduplicate per participant, `results` holds only the audience row's identity and attributes, and nothing writes to it after launch. Readers resolve an event's identity only through the `event_history` view: its recipient through the participant link, and the address of a legacy event that matched no single recipient of its own campaign through `ruphish_legacy_event_attributions`. Reads follow the campaign's `reporting_mode` and return a type for that mode (`reporting::Rows`, `campaign::Audience`, the webhook `Body`), so identity cannot leak by forgetting to erase it. A pseudonymous read of a campaign, its events or a webhook never selects from `results` or `event_history`: it takes events and `ruphish_participants` directly and follows the participant link only to `ruphish_delivery`. It fails when the stored mode or reference is invalid instead of falling back to identified data. The delivery view alone keeps addresses in both modes, and names no participant for a pseudonymous campaign. Mode-independent aggregates such as the overview and audience totals may count those tables, but return only counts. Events are the only engagement authority. Every recipient has one `ruphish_delivery` row, created at launch (or by migration 2 for imported recipients), and it is the only delivery authority: the Gophish-compatible `status`, `send_date` and `modified_date` are derived through `ruphish_domain::campaign::recipient_status` and `recipient_modified` from that row and the recipient's events; no table stores them. The MySQL and PostgreSQL startup checks compare that view with the catalog text stored in `history_view.sql`, so regenerate the file from a fresh server when the view changes. Test seeds that insert launched recipients with raw SQL must then run the provider's statement in `crates/ruphish-adapters/tests/support/seeded_audience.rs` (or `Inspector::attribute_audience`), which gives those recipients the participants and deliveries launch would, and insert recipient events afterwards with their `participant_id`.
3. Return the confirmed record and any display identities through the existing `attribution::Saved<T>` boundary. A required identity lookup failure must roll back the write rather than fail response construction after commit.
4. Implement equivalent guarantees for every provider. SQL syntax and locking differ, but caller-visible outcomes must agree.
5. Extend shared provider scenarios and add provider-specific failure cases where the implementation differs. Test through the facade or real executable; use independent SQL for setup, observation, and fault injection.

Read an authorized bounded snapshot before rendering, export generation, or external network work. Release the database transaction before those expensive operations. Persist work ownership and outcome transitions through the provider's atomic contracts.

## Preserve shared-resource semantics

Historical `user_id` and `owner_id` columns on shared resources store creator attribution, not private access scope. Accounts, sessions, caller-scoped launch idempotency, and worker leases retain their distinct ownership rules. Deleting an account must not delete shared work.

Imported duplicate names are retained. New shared names are checked under the management write lock, and ambiguous name lookups are rejected. Do not introduce a global unique constraint or rename every ownership column without addressing these different meanings and imported data.

## Failure and uncertainty

A transaction can commit even when its acknowledgement is lost. Preserve typed uncertain outcomes and reconcile through durable operation identity. Do not turn every transport failure into a definite rollback or automatically resend a possibly accepted SMTP message.

Test the relevant cancellation, lock-timeout, pool-recovery, competing-writer, stale-generation, and process-restart cases. SQLite acquires its write transaction before reading the current revision. Server providers serialize short management writes and lock relevant rows before comparing and replacing state. Worker leases remain separate from configuration revisions.

## Add a migration

Released migrations are immutable. The initial schemas are `crates/ruphish-adapters/migrations/{sqlite,mysql,postgres}/1_baseline.sql`. Append forward migrations when changing a released schema; do not edit a released file or its recorded checksum.

The current providers construct their SQLx migration lists explicitly in `src/database/sqlite/startup/migrations.rs`, `src/database/mysql/startup/migrations.rs`, and `src/database/postgres/startup/migrations.rs`. Adding a SQL file to a directory alone does not register it.

For a schema change:

1. Add the forward SQL for every affected provider and register it in that provider's migrator with an ordered version.
2. Trace fresh initialization, upgrade from each supported Ruphish schema, and startup with an already-current database.
3. Update the schema verification expectations and any code that assumes the baseline is the complete current schema. Include indexes, views, constraints, defaults, and provider metadata.
4. Preserve Gophish conversion into a valid Ruphish schema and its subsequent application migrations. Check recovery of interrupted MySQL publication and SQLite rollback/reopen.
5. Verify fresh and upgraded schemas agree, data is preserved or deliberately transformed, and modified/unknown migration histories are rejected.

MySQL commits each DDL statement implicitly, so a forward migration that stops part way cannot roll back. MySQL forward migrations therefore run through the resumable runner in `src/database/mysql/startup/migrations.rs`, not through SQLx's `apply`, which would leave a dirty history row that startup rejects. Declare a MySQL forward migration in `src/database/mysql/startup/forward.rs` as explicit steps: schema steps, each one DDL statement with the objects it creates (`Effect::Create`) or a view it replaces (`Effect::Replace`); the data, kept in `migrations/mysql/<version>_<name>.sql`; and removal steps, each one DDL statement with the objects it removes (`Effect::Remove`). The runner never infers objects from SQL text. Before the first schema step it creates the `_ruphish_migration_progress` marker in its `schema` phase, after refusing to start if any object the migration creates already exists. It commits the data, the history row and the move to the `removal` phase in one transaction, and drops the marker after the last removal step. A start that finds the marker resumes in its phase: it skips schema steps whose objects exist and removal steps whose objects are gone, and rejects a step whose objects are found only partly, because MySQL applies each statement as a whole. A recorded migration without a marker is complete and is never evaluated again, so a removed object that reappears is schema drift that startup validation rejects, never removes. The recorded checksum covers every step and the data. Do not use temporary tables in migrations: the documented MySQL grants exclude `CREATE TEMPORARY TABLES`.

SQL files are pinned to LF through Git attributes so checksums remain stable across platforms. Never initialize populated unrecognized storage as an empty installation.

Use lowercase `snake_case` identifiers, uppercase SQL keywords and types, two-space indentation, and one column or table constraint per line. Leave identifiers unquoted unless the provider requires quoting; MySQL uses backticks for reserved names such as `groups` and `key`, while PostgreSQL's `COLLATE "C"` retains its double quotes. Give seed inserts explicit column lists. Preserve the MySQL baseline's `-- Views` boundary and `CREATE TABLE` line prefixes: conversion uses them to separate and rename staging objects. Formatting changes still change migration checksums, so the released-migration rule applies to them too.

## Update schema verification

| Provider | Verification owner |
| --- | --- |
| SQLite | `src/database/sqlite/startup/schema.rs` compares schema objects with an independent in-memory database built from the registered migrations |
| MySQL | `src/database/mysql/startup/schema_inventory.sql`, `src/database/mysql/startup/schema.json`, and validation in `src/database/mysql/startup/migrations.rs` |
| PostgreSQL | The `INVENTORY` query and verification in `src/database/postgres/startup/migrations.rs`, `schema.json`, and checked view definitions |

All paths in this table are relative to `crates/ruphish-adapters/`. Generate changed server inventories from a fresh disposable schema after applying the intended migrations, using the same inventory query and normalization as the verifier. Exclude database names and data-dependent counters. For MySQL, use `SET NAMES utf8mb4 COLLATE utf8mb4_0900_bin`, matching application connections.

The inventories verify the schema independently of the migration journal. Do not hand-adjust expected metadata simply to silence a startup error. Check valid schemas on both supported server versions and deliberately alter schema objects to verify rejection.

## Maintain Gophish conversion

SQLite's `legacy.rs` recognizes historical schemas and converts their data; `startup.rs` owns locking, verified backups, and connection lifetime. MySQL's `preflight.rs` recognizes source schemas, `upgrade.rs` converts into staging tables, and `migrations.rs` publishes or resumes the conversion. PostgreSQL has no Gophish importer.

Keep original Gophish SQL in `tests/fixtures/sqlite-legacy/` and `tests/fixtures/mysql-legacy/`, with provenance and license notices. Runtime recognition inventories and independent fixtures must agree. Preserve supported identities, hashes, attribution, dates, queue dispositions, and service configuration while applying the documented privacy transformations.

Use the [migration guide](../../migration/from-gophish/index.md) for operator-visible behavior. Development tests must additionally challenge interrupted conversion, malformed or altered schemas, unknown histories, and reopen after success or failure.

## Verify the change

Use [database-provider tests](../testing/database-provider-tests.md) for focused checks, server preparation, version matrices, and cleanup. Run affected consumers when changing shared semantics. Keep [legacy-test obligations](../../../tests/legacy-test-map.toml) accurate and report ignored server cases separately from executed results.
