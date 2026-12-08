import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { runInNewContext } from 'node:vm';
import picomatch from 'picomatch';
import { parse } from 'yaml';

// Exercise the actual inline gate, including missing outputs and dependency skips.
const workflow = readFileSync(
  new URL('../workflows/validation.yml', import.meta.url),
  'utf8',
).replaceAll('\r\n', '\n');
const gate = workflow.match(/node --input-type=module <<'NODE'\n([\s\S]*?)\n\s*NODE/)[1];
const groups = ['product', 'persistence', 'public'];
const jobs = ['assets', 'native', 'platforms', 'database', 'dependencies', 'public'];
const workflowJobs = parse(workflow).jobs;

function outputs(selected, full = false) {
  const paths = Object.fromEntries(
    groups.map((group) => [group, String(selected.includes(group))]),
  );
  const context = { inputs: { full }, steps: { paths: { outputs: paths } } };
  return Object.fromEntries(
    Object.entries(workflowJobs.changes.outputs).map(([name, expression]) => [
      name,
      runInNewContext(expression.slice(3, -2), context),
    ]),
  );
}

function results(selected = [], succeeded = []) {
  return {
    changes: {
      result: 'success',
      outputs: outputs(selected),
    },
    ...Object.fromEntries(
      jobs.map((job) => [
        job,
        { result: job === 'dependencies' || succeeded.includes(job) ? 'success' : 'skipped' },
      ]),
    ),
  };
}

function check(value) {
  runInNewContext(gate, { process: { env: { RESULTS: JSON.stringify(value) } } });
}

test('dependency job enforces policy without coupling validation to new advisories', () => {
  const job = workflow.match(/^ {2}dependencies:\n([\s\S]*?)(?=^ {2}\w+:)/m)[1];
  assert.doesNotMatch(job, /^ {4}(?:if|needs):/m);
  assert.match(job, /run: cargo deny check bans licenses sources\n/);
  assert.doesNotMatch(workflow, /cargo deny check[^\n]*advisories/);
});

test('scheduled advisories fail independently while release still requires them', () => {
  const advisories = readFileSync(
    new URL('../workflows/advisories.yml', import.meta.url),
    'utf8',
  ).replaceAll('\r\n', '\n');
  assert.match(advisories, /^ {2}schedule:\n {4}- cron:/m);
  assert.match(advisories, /^ {2}workflow_dispatch:/m);
  assert.match(advisories, /run: cargo deny check advisories\n/);
  assert.doesNotMatch(advisories, /continue-on-error|\|\|\s*true/);
  assert.doesNotMatch(advisories, /uses: \.\/\.github\/workflows\/validation\.yml/);

  const release = readFileSync(
    new URL('../workflows/release.yml', import.meta.url),
    'utf8',
  ).replaceAll('\r\n', '\n');
  const security = release.match(/^ {2}security:\n([\s\S]*?)(?=^ {2}\w+:)/m)[1];
  assert.match(security, /run: cargo deny check advisories\n/);
  assert.doesNotMatch(security, /continue-on-error|\|\|\s*true/);
  const assets = release.match(/^ {2}assets:\n([\s\S]*?)(?=^ {2}\w+:)/m)[1];
  assert.match(assets, /^ {4}needs: \[[^\n]*\bsecurity\b[^\n]*\]/m);
});

test('housekeeping and website changes can pass without product jobs', () => {
  check(results());
});

test('changed filenames select their suites and every required distribution', () => {
  const filterPath = workflowJobs.changes.steps.find((step) => step.id === 'paths').with.filters;
  const filters = parse(readFileSync(new URL(`../../${filterPath}`, import.meta.url), 'utf8'));
  for (const [file, expected] of [
    ['LICENSE', ['assets', 'dependencies', 'public']],
    ['THIRD-PARTY-NOTICES.md', ['assets', 'dependencies', 'public']],
    ['clippy.toml', ['assets', 'native', 'platforms', 'dependencies']],
    ['docs/api/company-settings.md', ['dependencies']],
    [
      'crates/ruphish-domain/src/settings.rs',
      ['assets', 'native', 'platforms', 'database', 'dependencies'],
    ],
  ]) {
    const selected = groups.filter((group) =>
      picomatch(filters[group].flat(Infinity), { dot: true })(file),
    );
    const value = results(selected, expected);
    const enabled = jobs.filter((job) =>
      runInNewContext(workflowJobs[job].if ?? 'true', { needs: value }),
    );
    assert.deepEqual(enabled, expected, file);
    for (const job of enabled) {
      for (const need of [workflowJobs[job].needs ?? []].flat()) {
        assert.equal(value[need].result, 'success', `${file}: ${job} needs ${need}`);
      }
    }
    check(value);
  }
  assert.deepEqual(outputs([], true), {
    assets: 'true',
    product: 'true',
    persistence: 'true',
    public: 'true',
  });
});

test('dependency policy cannot be skipped or fail even for housekeeping changes', () => {
  for (const status of ['failure', 'cancelled', 'skipped', undefined]) {
    const value = results();
    value.dependencies.result = status;
    assert.throws(() => check(value), /dependencies: expected success/);
  }
  const value = results();
  delete value.dependencies;
  assert.throws(() => check(value));
});

test('each distribution consumer requires assets even when selected alone', () => {
  check(results(['product'], ['assets', 'native', 'platforms']));
  check(results(['persistence'], ['assets', 'database']));
  check(results(['public'], ['assets', 'public']));
  check(results(['product', 'persistence'], ['assets', 'native', 'platforms', 'database']));
  check(results(groups, jobs));
});

test('failed, cancelled and skipped selected jobs cannot pass', () => {
  for (const job of ['changes', ...jobs]) {
    for (const status of ['failure', 'cancelled', 'skipped']) {
      const value = results(groups, jobs);
      value[job].result = status;
      assert.throws(() => check(value), undefined, `${job}: ${status}`);
    }
  }
});

test('missing or malformed path outputs fail closed', () => {
  for (const group of Object.keys(workflowJobs.changes.outputs)) {
    for (const output of [undefined, '', 'yes']) {
      const value = results();
      value.changes.outputs[group] = output;
      assert.throws(() => check(value), /Missing path group/);
    }
  }
});

test('unexpected jobs cannot hide failures behind unselected groups', () => {
  for (const job of jobs.filter((job) => job !== 'dependencies')) {
    for (const status of ['success', 'failure', 'cancelled']) {
      const value = results();
      value[job].result = status;
      assert.throws(() => check(value), undefined, `${job}: ${status}`);
    }
  }
});
