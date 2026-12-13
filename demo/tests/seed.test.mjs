import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, writeFile, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { resolve, join } from 'node:path';
import { createServer } from 'node:net';
import { DatabaseSync } from 'node:sqlite';
import { dataset } from '../../assets/website-demo/dataset.mjs';
import { seed } from '../../assets/website-demo/seed.mjs';
import { createDemoApi } from '../../crates/ruphish-ui/web/demo/api.mjs';

test('the sole dataset seeds installed SQLite schema, survives reopen, and disables outbound integrations', async () => {
  const state = await mkdtemp(join(tmpdir(), 'ruphish-demo-seed-'));
  const listener = createServer();
  listener.listen(0, '127.0.0.1');
  await once(listener, 'listening');
  const port = listener.address().port;
  await new Promise((resolve) => listener.close(resolve));
  const database = join(state, 'demo.db');
  const config = join(state, 'config.json');
  const executable = resolve(
    process.env.CARGO_TARGET_DIR ?? 'target',
    'debug',
    process.platform === 'win32' ? 'ruphish.exe' : 'ruphish',
  );
  let child;
  let closed;
  async function stop() {
    if (!child) {
      return;
    }
    child.kill();
    await closed;
    child = undefined;
  }
  async function start() {
    child = spawn(executable, ['--config', config, '--mode', 'admin', '--disable-mailer'], {
      cwd: resolve('.'),
      stdio: ['ignore', 'pipe', 'pipe'],
      env: { ...process.env, GOPHISH_INITIAL_ADMIN_PASSWORD: 'Synthetic-Seed-Test-Only-942!' },
    });
    closed = once(child, 'close');
    // Observe readiness without relaying bootstrap credentials into test output.
    child.stdout.resume();
    child.stderr.setEncoding('utf8');
    await new Promise((resolve, reject) => {
      let output = '';
      const read = (chunk) => {
        output = (output + chunk).slice(-4096);
        if (/RUPHISH_READY \{[^\n]*\}/.test(output)) {
          child.stderr.off('data', read);
          child.stderr.resume();
          resolve();
        }
      };
      child.stderr.on('data', read);
      child.once('error', reject);
      child.once('exit', () =>
        reject(new Error('Disposable seed application exited before readiness')),
      );
    });
  }
  try {
    await writeFile(
      config,
      JSON.stringify({
        admin_server: { listen_url: `127.0.0.1:${port}`, use_tls: false },
        db_name: 'sqlite3',
        db_path: database,
        logging: { level: 'warn', filename: join(state, 'app.log') },
      }),
    );
    await start();
    await stop();
    let db = new DatabaseSync(database);
    let apiKey;
    let formerColleagueId;
    try {
      seed(db, 1793016000);
      apiKey = db.prepare("SELECT api_key FROM users WHERE username='demo'").get().api_key;
      formerColleagueId = db
        .prepare("SELECT id FROM ruphish_deleted_accounts WHERE username='Morgan Brooks'")
        .get().id;
      assert.equal(db.prepare('SELECT id FROM users WHERE id=?').get(formerColleagueId), undefined);
    } finally {
      db.close();
    }
    await start();
    for (const path of [
      '/api/templates/1',
      '/api/overview',
      '/api/overview/posture?window=all',
      '/api/campaigns/directory',
      '/api/campaigns/3',
      '/api/campaigns/3/delivery',
      '/api/campaigns/3/results',
      '/api/webhooks/',
      '/api/reporting-mailboxes/',
      '/api/learning-pages/1',
      '/api/campaign-drafts/1',
    ]) {
      const response = await fetch(`http://127.0.0.1:${port}${path}`, {
        headers: { Authorization: `Bearer ${apiKey}` },
      });
      assert.equal(response.status, 200, path);
      const value = await response.json();
      if (path === '/api/templates/1') {
        assert.equal(value.created_at, dataset(1793016000).templates[0].created_at);
        assert.equal(typeof value.created_by.id, 'number');
        assert.equal(typeof value.edited_by.id, 'number');
        assert.ok(Number.isFinite(Date.parse(value.edited_at)));
      }
      if (path === '/api/overview') {
        assert.equal(value.recent.length, 4);
      }
      if (path === '/api/campaigns/3/delivery') {
        assert.equal(value.campaign.send_by_date, '2026-10-23T13:00:00Z');
      }
      if (path === '/api/campaigns/3') {
        assert.deepEqual(value.created_by, {
          id: formerColleagueId,
          username: 'Morgan Brooks',
          deleted: true,
        });
        assert.equal(value.smtp.from_address, 'Awareness team <awareness@example.test>');
        assert.equal(value.smtp.host, '');
        assert.equal(value.smtp.has_password, false);
        assert.ok(value.page.html.length > 0);
        assert.ok(value.template.html.length > 0 || value.template.text.length > 0);
      }
      if (path.includes('posture')) {
        // Fixed historical deliveries must not age out as the server's real clock advances.
        assert.equal(value.window, 'all');
        assert.equal(value.since, null);
        assert.equal(value.delivered, 1337); // 400 baseline + 617 benefits + 320 delivery.
      }
    }
    const memory = new Map();
    const demo = createDemoApi({
      now: 1793016000,
      storage: {
        getItem: (k) => memory.get(k),
        setItem: (k, v) => memory.set(k, v),
        removeItem: (k) => memory.delete(k),
      },
    });
    const post = (path, body) =>
      demo.execute(
        new Request(`https://demo.example.test${path}`, {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body: JSON.stringify(body),
        }),
      );
    assert.equal(
      (await post('/auth/login', { username: 'demo', password: 'demodemo' })).status,
      200,
    );
    for (const id of [1, 2, 3, 4, 5]) {
      const path = `/api/smtp/${id}/tests`;
      const actual = await fetch(`http://127.0.0.1:${port}${path}`, {
        headers: { Authorization: `Bearer ${apiKey}` },
      });
      assert.equal(actual.status, 200);
      const seeded = await actual.json();
      const simulated = await (
        await demo.execute(new Request(`https://demo.example.test${path}`))
      ).json();
      for (const key of [
        'generation',
        'required',
        'eligible',
        'active',
        'connection',
        'email',
        'history',
      ]) {
        const stripProfileId = (value) =>
          JSON.parse(
            JSON.stringify(value, (key, field) => (key === 'profile_id' ? undefined : field)),
          );
        assert.deepEqual(
          stripProfileId(seeded[key]),
          stripProfileId(simulated[key]),
          `${path}: ${key}`,
        );
      }
    }
    for (const recipient of [20001, 20010, 20024, 20028]) {
      const path = `/api/campaigns/2/results?recipients=${recipient}`;
      const live = await fetch(`http://127.0.0.1:${port}${path}`, {
        headers: { Authorization: `Bearer ${apiKey}` },
      });
      const simulated = await demo.execute(new Request(`https://demo.example.test${path}`));
      assert.equal(live.status, 200);
      assert.equal(simulated.status, 200);
      const observations = (response) =>
        response.events.map((e) => ({ id: e.id, client: e.client })).sort((a, b) => a.id - b.id);
      const expected = dataset(1793016000).campaigns[1].results.find((r) => r.id === recipient);
      assert.deepEqual(observations(await live.json()), observations(expected));
      assert.deepEqual(observations(await simulated.json()), observations(expected));
    }
    for (const [query, totals] of [
      ['source=public', { accepted: 0, opened: 460, clicked: 54, submitted: 10, reported: 68 }],
      ['source=application', { accepted: 617, opened: 0, clicked: 0, submitted: 0, reported: 0 }],
      [
        'source=public&recipients=20010&event=email_opened,link_clicked',
        { accepted: 0, opened: 3, clicked: 2, submitted: 0, reported: 0 },
      ],
      ['source=mailbox', { accepted: 0, opened: 0, clicked: 0, submitted: 0, reported: 67 }],
      ['source=operator', { accepted: 0, opened: 31, clicked: 4, submitted: 2, reported: 5 }],
      [
        'source=mailbox&event=link_clicked',
        { accepted: 0, opened: 0, clicked: 0, submitted: 0, reported: 0 },
      ],
    ]) {
      const path = `/api/campaigns/2/results?${query}`;
      const response = await fetch(`http://127.0.0.1:${port}${path}`, {
        headers: { Authorization: `Bearer ${apiKey}` },
      });
      assert.equal(response.status, 200, path);
      const actual = await response.json();
      const sample = await (
        await demo.execute(new Request(`https://demo.example.test${path}`))
      ).json();
      assert.deepEqual(actual.totals, totals, path);
      assert.deepEqual(sample.totals, totals, path);
      assert.equal(actual.event_total, sample.event_total, path);
      assert.equal(actual.recipient_total, sample.recipient_total, path);
      assert.deepEqual(actual.unique, sample.unique, path);
      assert.deepEqual(actual.first_observed, sample.first_observed, path);
      assert.deepEqual(actual.last_observed, sample.last_observed, path);
    }
    const exportPath =
      '/api/campaigns/3/export?format=csv&scope=recipients&recipients=30001,30002&limit=1&offset=1';
    const live = await fetch(`http://127.0.0.1:${port}${exportPath}`, {
      headers: { Authorization: `Bearer ${apiKey}` },
    });
    const simulated = await demo.execute(new Request(`https://demo.example.test${exportPath}`));
    assert.equal(live.status, 200);
    assert.equal(simulated.status, 200);
    const liveCsv = await live.text();
    const demoCsv = await simulated.text();
    for (const columns of [
      null,
      ['Email', 'Send Date (UTC)', 'Modified Date (UTC)', 'Accepted events'],
    ]) {
      const actual = await (
        await post('/api/import/group/review', { content: liveCsv, columns })
      ).json();
      const sample = await (
        await post('/api/import/group/review', { content: demoCsv, columns })
      ).json();
      assert.deepEqual(
        sample,
        actual,
        'demo exports must match real server headers and recipient values',
      );
      assert.equal(actual.targets.length, 2);
      assert.deepEqual(actual.errors, []);
    }
    await stop();
    db = new DatabaseSync(database);
    try {
      const count = (table) => db.prepare(`SELECT count(*) AS n FROM ${table}`).get().n;
      const events = db.prepare('SELECT id,kind,source,client FROM events ORDER BY id').all();
      const expectedEvents = dataset(1793016000).campaigns.flatMap((c) =>
        c.results.flatMap((r) => r.events),
      );
      assert.deepEqual(
        events.map((e) => [e.id, JSON.parse(e.client)]),
        expectedEvents.sort((a, b) => a.id - b.id).map((e) => [e.id, e.client]),
      );
      const clients = events.filter((e) => e.client !== null);
      assert.ok(clients.length > 0);
      assert.ok(
        clients.every(
          (e) => e.source === 'public' && ['link_clicked', 'form_submitted'].includes(e.kind),
        ),
      );
      assert.deepEqual([...new Set(clients.map((e) => JSON.parse(e.client).device))].sort(), [
        'desktop',
        'mobile',
        'tablet',
        'unknown',
      ]);
      assert.ok(
        events.some((e) => e.source === 'public' && e.kind === 'link_clicked' && e.client === null),
        'older click observations retain unavailable client information',
      );
      assert.equal(count('users'), 6);
      assert.equal(count('campaigns'), 4);
      assert.deepEqual(
        db
          .prepare('SELECT completed_date FROM campaigns ORDER BY id')
          .all()
          .map((r) => r.completed_date),
        ['2026-09-11T17:00:00.000Z', '2026-10-12T17:00:00.000Z', '', ''],
      );
      const observed = (kind) =>
        db
          .prepare(
            'SELECT count(*) AS n FROM events e JOIN ruphish_participant_recipients l ON l.participant_id=e.participant_id WHERE l.result_id=20010 AND e.kind=?',
          )
          .get(kind).n;
      assert.ok(observed('link_clicked') > 0, 'later reopens keep the recorded progression');
      assert.equal(observed('form_submitted'), 0);
      assert.equal(observed('email_opened'), 3);
      const recipient = dataset(1793016000).campaigns[2].results[0];
      assert.equal(
        db.prepare('SELECT due FROM ruphish_delivery WHERE result_id=?').get(recipient.id).due,
        recipient.due,
      );
      assert.equal(count('groups'), 6);
      assert.equal(count('webhooks'), 3);
      assert.equal(
        db.prepare('SELECT count(*) AS n FROM ruphish_webhook_state WHERE owner_id=1').get().n,
        2,
      );
      assert.equal(
        db
          .prepare('SELECT count(*) AS n FROM ruphish_webhook_state WHERE owner_id=?')
          .get(formerColleagueId).n,
        1,
      );
      assert.equal(count('ruphish_mailboxes'), 2);
      assert.equal(count('ruphish_campaign_drafts'), 2);
      assert.equal(db.prepare('SELECT count(*) AS n FROM webhooks WHERE is_active<>0').get().n, 0);
      assert.equal(
        db.prepare('SELECT count(*) AS n FROM ruphish_mailboxes WHERE enabled<>0').get().n,
        0,
      );
      assert.equal(
        db.prepare('SELECT count(*) AS n FROM ruphish_domains WHERE enabled<>0').get().n,
        0,
      );
      assert.equal(
        db.prepare("SELECT count(*) AS n FROM ruphish_delivery WHERE state='failed'").get().n,
        12,
      );
      assert.deepEqual(db.prepare('PRAGMA foreign_key_check').all(), []);
      assert.throws(() => seed(db), /fresh disposable administrator/);
      assert.equal(count('campaigns'), 4);
    } finally {
      db.close();
    }
  } finally {
    await stop();
    // This directory comes directly from mkdtemp, never from user-controlled path input.
    await rm(state, { recursive: true, force: true });
  }
});
