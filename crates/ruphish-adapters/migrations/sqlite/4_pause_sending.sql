-- Ruphish 0.2.0. Campaign-owned sending hold for pause/resume (issues #117, #118).
--
-- ruphish_sending_hold holds at most one row per campaign: its current desired
-- state and a monotonic command sequence used to reject stale/conflicting
-- pause/resume commands regardless of clock skew. Absence of a row means
-- "resumed", so existing campaigns upgrade with no hold and no backfill is
-- needed here.
--
-- ruphish_sending_control_history is an append-only, campaign-scoped audit
-- log of who changed the hold and when. It is written in the same
-- transaction as the hold update and is kept separate from `events` so that
-- pause/resume actions never inflate recipient engagement metrics.

CREATE TABLE ruphish_sending_hold (
  campaign_id INTEGER PRIMARY KEY REFERENCES campaigns (id) ON DELETE CASCADE,
  state TEXT NOT NULL CHECK (state IN ('paused', 'resumed')),
  sequence INTEGER NOT NULL CHECK (sequence >= 0)
);

CREATE TABLE ruphish_sending_control_history (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  campaign_id INTEGER NOT NULL REFERENCES campaigns (id) ON DELETE CASCADE,
  actor INTEGER NOT NULL,
  state TEXT NOT NULL CHECK (state IN ('paused', 'resumed')),
  sequence INTEGER NOT NULL CHECK (sequence >= 0),
  at INTEGER NOT NULL
);

-- One history lookup per campaign (e.g. rendering recent pause/resume
-- activity) always wants the latest entries first.
CREATE INDEX ruphish_sending_control_history_campaign ON ruphish_sending_control_history (campaign_id, id DESC);

-- Enforce "repeated logical commands safe, stale commands rejected" at the
-- storage layer too: a given (campaign, sequence) pair can only ever be
-- recorded once, so a retried write that races a concurrent one cannot
-- double-append history for the same accepted transition.
CREATE UNIQUE INDEX ruphish_sending_control_history_sequence ON ruphish_sending_control_history (campaign_id, sequence);