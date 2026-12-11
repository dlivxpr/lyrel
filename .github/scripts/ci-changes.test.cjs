'use strict';

const assert = require('node:assert/strict');
const { execFile, execFileSync, spawnSync } = require('node:child_process');
const { existsSync, mkdtempSync, mkdirSync, readFileSync, writeFileSync, rmSync } = require('node:fs');
const { createServer } = require('node:http');
const { tmpdir } = require('node:os');
const path = require('node:path');
const { test } = require('node:test');
const { promisify } = require('node:util');

const script = path.resolve(__dirname, 'ci-changes.cjs');
const run = promisify(execFile);
const project = 'owner/repo';
const dispatchBranch = 'feature/dispatch';

function repository(t) {
  const directory = mkdtempSync(path.join(tmpdir(), 'lyrel-ci-changes-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  const git = (...args) => execFileSync('git', args, { cwd: directory, encoding: 'utf8' }).trim();
  git('init', '--quiet', '--initial-branch=main');
  git('config', 'user.name', 'CI fixture');
  git('config', 'user.email', 'ci@example.invalid');
  git('config', 'commit.gpgsign', 'false');
  const commit = (files) => {
    for (const [name, content] of Object.entries(files)) {
      const file = path.join(directory, name);
      mkdirSync(path.dirname(file), { recursive: true });
      writeFileSync(file, content);
    }
    git('add', '.');
    git('commit', '--quiet', '-m', 'fixture');
    return git('rev-parse', 'HEAD');
  };
  const before = commit({ 'src/main.rs': 'fn main() {}', 'docs/start.mdx': '# Start' });
  function invocation(event, sha, eventName, overrides) {
    const eventFile = path.join(directory, '.git', 'event.json');
    writeFileSync(eventFile, JSON.stringify(event));
    return {
      cwd: directory,
      encoding: 'utf8',
      env: { ...process.env, GITHUB_EVENT_NAME: eventName, GITHUB_EVENT_PATH: eventFile,
        GITHUB_SHA: sha, GITHUB_OUTPUT: '', GITHUB_REF: 'refs/heads/main', ...overrides },
    };
  }
  function classify(event, sha = git('rev-parse', 'HEAD'), eventName = 'push', overrides) {
    const result = spawnSync(process.execPath, [script], invocation(event, sha, eventName, overrides));
    assert.equal(result.status, 0, result.stderr);
    return JSON.parse(result.stdout);
  }
  function resolve(event, proof) {
    const result = spawnSync(process.execPath, ['-e', `
      const assert = require('node:assert/strict');
      const { resolveGate } = require(process.argv[1]);
      const { before, after } = JSON.parse(process.argv[2]);
      resolveGate(process.env, async identity => {
        assert.deepEqual(identity, { sourceSha: after, versionParent: before });
        return JSON.parse(process.argv[3]);
      }).then(decision => console.log(JSON.stringify(decision)));
    `, script, JSON.stringify(event), JSON.stringify(proof)], invocation(event, event.after, 'push'));
    assert.equal(result.status, 0, result.stderr);
    return JSON.parse(result.stdout);
  }
  async function dispatch(event, sha, apiUrl, overrides) {
    const output = path.join(directory, '.git', 'outputs');
    const { stdout } = await run(process.execPath, [script], invocation(event, sha, 'workflow_dispatch', {
      GITHUB_REF: `refs/heads/${dispatchBranch}`, GITHUB_REPOSITORY: project,
      GITHUB_API_URL: apiUrl, GITHUB_TOKEN: 'fixture-token', GITHUB_OUTPUT: output, ...overrides,
    }));
    const result = JSON.parse(stdout);
    const outputs = readFileSync(output, 'utf8');
    assert.ok(outputs.includes(`defer=${result.defer}\n`));
    assert.ok(outputs.includes(`heavy_key=${result.heavy_key}\n`));
    rmSync(output);
    return result;
  }
  return { git, commit, before, classify, dispatch, resolve };
}

function scopes(result) {
  return [result.desktop, result.linux, result.server, result.release];
}

// PR 事件的分类对象是合并结果，因此 fixture 也必须真的构造一个双父 merge。
function pullRequest(t, { files, draft, labels = [], action = 'synchronize', label } = {}) {
  const repo = repository(t);
  repo.git('checkout', '--quiet', '-b', 'feature');
  const head = repo.commit(files);
  repo.git('checkout', '--quiet', 'main');
  const base = repo.git('rev-parse', 'HEAD');
  repo.git('merge', '--quiet', '--no-ff', 'feature', '-m', 'test merge');
  const merge = repo.git('rev-parse', 'HEAD');
  const request = { base: { sha: base }, head: { sha: head }, labels };
  if (draft !== undefined) request.draft = draft;
  const event = { action, pull_request: request };
  if (label !== undefined) event.label = { name: label };
  return { repo, event, merge };
}

function dispatchRepository(t) {
  const repo = repository(t);
  repo.git('update-ref', 'refs/remotes/origin/main', repo.before);
  repo.git('checkout', '--quiet', '-b', dispatchBranch);
  const event = { ref: `refs/heads/${dispatchBranch}`, repository: { full_name: project }, inputs: { scope: 'ci' } };
  return { repo, event };
}

function openPullRequest(sha) {
  return { state: 'open', head: { ref: dispatchBranch, sha, repo: { full_name: project } },
    base: { ref: 'main', repo: { full_name: project } } };
}

async function pullRequestApi(t, body, status = 200) {
  const requests = [];
  const server = createServer((request, response) => {
    requests.push({ method: request.method, url: new URL(request.url, 'http://localhost') });
    response.writeHead(status, { 'content-type': 'application/json' });
    response.end(JSON.stringify(body));
  });
  await new Promise((resolve, reject) => server.once('error', reject).listen(0, '127.0.0.1', resolve));
  t.after(() => server.close());
  return { url: `http://127.0.0.1:${server.address().port}`, requests };
}

test('a manual run defers all heavy jobs to a matching open draft PR', async (t) => {
  const { repo, event } = dispatchRepository(t);
  const head = repo.commit({ 'Cargo.toml': '[workspace]\n' });
  const request = { ...openPullRequest(head), draft: true };
  const api = await pullRequestApi(t, [request]);
  const result = await repo.dispatch(event, head, api.url);
  assert.equal(result.defer, true);
  assert.deepEqual(scopes(result), [false, false, false, false]);
  assert.equal(result.production, false);
  assert.deepEqual(result.matrix.include, []);
  assert.equal(api.requests.length, 1);
  const [{ method, url }] = api.requests;
  assert.equal(method, 'GET');
  assert.equal(url.pathname, '/repos/owner/repo/pulls');
  assert.equal(url.searchParams.get('state'), 'open');
  assert.equal(url.searchParams.get('head'), 'owner:feature/dispatch');

  const full = await repo.dispatch({ ...event, inputs: { scope: 'full' } }, head, api.url);
  assert.equal(full.defer, true);
  assert.deepEqual(scopes(full), [false, false, false, false]);
  assert.equal(full.production, false);

  assert.equal(api.requests.length, 2, 'defer requires no workflow run history');
  repo.git('checkout', '--quiet', 'main');
  repo.git('merge', '--quiet', '--no-ff', dispatchBranch, '-m', 'test merge');
  request.base.sha = repo.before;
  const pr = repo.classify({ action: 'synchronize', pull_request: request }, undefined, 'pull_request', { GITHUB_REPOSITORY: project });
  assert.match(result.heavy_key, new RegExp(`^${head}-[0-9a-f]{64}$`));
  assert.equal(pr.heavy_key, result.heavy_key);
  request.head.repo.full_name = 'owner/fork';
  const fork = repo.classify({ action: 'synchronize', pull_request: request }, undefined, 'pull_request', { GITHUB_REPOSITORY: project });
  assert.equal(fork.heavy_key, '');
});

test('a standalone manual run classifies against the main merge-base, excluding main-only changes', async (t) => {
  const { repo, event } = dispatchRepository(t);
  const head = repo.commit({ 'crates/lyrel-cli/src/main.rs': 'fn main() {}' });
  repo.git('checkout', '--quiet', 'main');
  const main = repo.commit({ '.cargo/config.toml': '[build]\n' });
  repo.git('update-ref', 'refs/remotes/origin/main', main);
  repo.git('checkout', '--quiet', dispatchBranch);
  const api = await pullRequestApi(t, []);
  const result = await repo.dispatch(event, head, api.url);
  assert.equal(result.defer, false);
  assert.deepEqual(scopes(result), [true, true, false, false]);
  assert.equal(result.tier, 'fast');
  assert.equal(result.production, false);
  assert.equal(result.fail_fast, false);
  assert.deepEqual(result.matrix.include.map(row => row.target),
    ['x86_64-pc-windows-msvc', 'x86_64-unknown-linux-gnu']);
});

test('only an open PR with the same repository, branch and head can replace manual validation', async (t) => {
  const { repo, event } = dispatchRepository(t);
  const head = repo.commit({ 'docs/start.mdx': '# Manual update' });
  const request = openPullRequest(head);
  const api = await pullRequestApi(t, [
    openPullRequest(repo.before),
    { ...request, head: { ...request.head, repo: { full_name: 'owner/fork' } } },
    { ...request, head: { ...request.head, ref: 'feature/other' } },
    { ...request, base: { ...request.base, repo: { full_name: 'other/repo' } } },
    { ...request, state: 'closed' },
  ]);
  const result = await repo.dispatch(event, head, api.url);
  assert.equal(result.defer, false);
  assert.deepEqual(scopes(result), [false, false, false, false]);
  assert.equal(result.tier, 'fast');
});

test('standalone manual scope full keeps every platform, the production build and packaging', async (t) => {
  const { repo, event } = dispatchRepository(t);
  const head = repo.commit({ 'docs/start.mdx': '# Manual full' });
  const api = await pullRequestApi(t, []);
  const result = await repo.dispatch({ ...event, inputs: { scope: 'full' } }, head, api.url);
  assert.equal(result.defer, false);
  assert.equal(result.production, true);
  assert.equal(result.fail_fast, false);
  assert.equal(result.tier, 'full');
  assert.deepEqual(scopes(result), [true, true, true, true]);
  assert.deepEqual(result.matrix.include.map(row => row.target),
    ['aarch64-apple-darwin', 'x86_64-pc-windows-msvc', 'x86_64-unknown-linux-gnu']);
});

test('dispatch fallbacks validate fully in the same heavy group as the PR', async (t) => {
  const { repo, event } = dispatchRepository(t);
  const head = repo.commit({ 'docs/start.mdx': '# Manual update' });
  repo.git('checkout', '--quiet', 'main');
  repo.git('merge', '--quiet', '--no-ff', dispatchBranch, '-m', 'test merge');
  const request = openPullRequest(head);
  request.base.sha = repo.before;
  const pr = repo.classify({ action: 'synchronize', pull_request: request }, undefined, 'pull_request',
    { GITHUB_REPOSITORY: project });
  assert.notEqual(pr.heavy_key, '');
  repo.git('checkout', '--quiet', dispatchBranch);
  const unavailable = await pullRequestApi(t, { message: 'Forbidden' }, 403);
  const malformed = await pullRequestApi(t, [{ state: 'open', head: { sha: head } }]);
  const empty = await pullRequestApi(t, []);
  repo.git('update-ref', '-d', 'refs/remotes/origin/main');
  for (const { api, overrides } of [
    { api: unavailable },
    { api: malformed },
    { api: empty, overrides: { GITHUB_TOKEN: '' } },
    { api: empty },
  ]) {
    const result = await repo.dispatch(event, head, api.url, overrides);
    assert.equal(result.defer, false);
    assert.equal(result.heavy_key, pr.heavy_key);
    assert.equal(result.tier, 'full');
    assert.deepEqual(scopes(result), [true, true, true, false]);
  }
  const result = await repo.dispatch({ ...event, inputs: { scope: 'unknown' } }, head, empty.url);
  assert.equal(result.defer, false);
  assert.equal(result.heavy_key, pr.heavy_key);
  assert.deepEqual(scopes(result), [true, true, true, true]);
  assert.equal(empty.requests.length, 1, 'missing credentials and invalid scope skip the PR lookup');
});

test('dispatch with an unverified branch, repository or checkout has no shared key', async (t) => {
  const { repo, event } = dispatchRepository(t);
  const head = repo.commit({ 'docs/start.mdx': '# Manual update' });
  const api = await pullRequestApi(t, [openPullRequest(head)]);
  for (const [payload, sha] of [
    [{ ...event, ref: 'refs/heads/other' }, head],
    [{ ...event, repository: { full_name: 'other/repo' } }, head],
    [event, repo.before],
  ]) {
    const result = await repo.dispatch(payload, sha, api.url);
    assert.equal(result.defer, false);
    assert.equal(result.heavy_key, '');
    assert.equal(result.tier, 'full');
    assert.deepEqual(scopes(result), [true, true, true, false]);
  }
  assert.equal(api.requests.length, 0);
});

test('a multi-commit push ending in documentation still validates the earlier core change', (t) => {
  const repo = repository(t);
  repo.commit({ 'crates/lyrel-foundation/src/lib.rs': 'pub fn changed() {}' });
  const after = repo.commit({ 'docs/start.mdx': '# Updated guide' });
  assert.deepEqual(scopes(repo.classify({ before: repo.before, after })), [true, true, true, false]);
});

function versionWorkspace(t) {
  const repo = repository(t);
  const manifest = (version) => `[package]
name = "fixture"
version.workspace = true
edition = "2024"

[dependencies]
member = { path = "member" }
outside = { path = "outside" }

[workspace]
members = ["member"]
exclude = ["outside"]
resolver = "3"

[workspace.package]
version = "${version}"
`;
  const lock = (version, outsideVersion = '3.0.0') => `# This file is automatically @generated by Cargo.
# It is not intended for manual editing.
version = 4

[[package]]
name = "fixture"
version = "${version}"
dependencies = [
 "member",
 "outside",
]

[[package]]
name = "member"
version = "${version}"

[[package]]
name = "outside"
version = "${outsideVersion}"
`;
  const before = repo.commit({
    'Cargo.toml': manifest('1.0.0'), 'Cargo.lock': lock('1.0.0'),
    'member/Cargo.toml': '[package]\nname = "member"\nversion.workspace = true\nedition = "2024"\n',
    'member/src/lib.rs': 'pub fn member() {}\n',
    'outside/Cargo.toml': '[package]\nname = "outside"\nversion = "3.0.0"\nedition = "2024"\n',
    'outside/src/lib.rs': 'pub fn outside() {}\n',
  });
  const bump = { 'Cargo.toml': manifest('1.1.0'), 'Cargo.lock': lock('1.1.0') };
  return { ...repo, before, bump, lock };
}

test('an immediate main version bump gets Windows production only with a verified parent gate', (t) => {
  const repo = versionWorkspace(t);
  const after = repo.commit(repo.bump);
  const event = { before: repo.before, after, ref: 'refs/heads/main' };
  const decision = repo.classify(event);
  assert.equal(decision.version_parent, repo.before);
  assert.equal(decision.tier, 'full');
  assert.deepEqual(scopes(decision), [true, true, true, false]);

  for (const proof of [{ reuse: true, releaseReuse: true }, { reuse: false, versionReuse: true }]) {
    const normal = repo.resolve(event, proof);
    assert.equal(normal.reuse, false);
    assert.equal(normal['release-reuse'], false);
    assert.deepEqual(normal.matrix.include.map(row => row.target), [
      'aarch64-apple-darwin', 'x86_64-pc-windows-msvc', 'x86_64-unknown-linux-gnu',
    ]);
  }
  const fast = repo.resolve(event, { reuse: true, versionReuse: true });
  assert.deepEqual(scopes(fast), [true, false, false, false]);
  assert.equal(fast.tier, 'fast');
  assert.equal(fast.production, true);
  assert.equal(fast.reuse, true);
  assert.equal(fast.fail_fast, false);
  assert.deepEqual(fast.matrix.include, [{ runner: 'windows-latest', target: 'x86_64-pc-windows-msvc' }]);

  assert.equal(repo.classify(event, after, 'push', { GITHUB_REF: 'refs/heads/feature' }).version_parent, '');
  assert.equal(repo.classify({ ...event, forced: true }).version_parent, '');
  assert.equal(repo.classify({ ...event, before: repo.git('rev-parse', `${repo.before}^`) }).version_parent, '');
  repo.git('checkout', '--quiet', '-b', 'bump');
  repo.git('checkout', '--quiet', '-B', 'main', repo.before);
  repo.git('merge', '--quiet', '--no-ff', 'bump', '-m', 'merge version bump');
  const merge = repo.git('rev-parse', 'HEAD');
  assert.equal(repo.classify({ ...event, after: merge }).version_parent, '');
  assert.equal(repo.classify({ pull_request: { base: { sha: repo.before }, head: { sha: after } } },
    merge, 'pull_request').version_parent, '');
});

for (const [name, change] of [
  ['dependency', ({ bump }) => ({ 'Cargo.toml': bump['Cargo.toml'].replace('path = "member"', 'path = "member", default-features = false') })],
  ['feature', ({ bump }) => ({ 'Cargo.toml': `${bump['Cargo.toml']}\n[features]\nextra = []\n` })],
  ['unparseable manifest', ({ bump }) => ({ 'Cargo.toml': `${bump['Cargo.toml']}\n[` })],
  ['external package version', ({ lock }) => ({ 'Cargo.lock': lock('1.1.0', '3.1.0') })],
  ['non-version lock content', ({ bump }) => ({ 'Cargo.lock': `${bump['Cargo.lock']}# change\n` })],
  ['missing workspace lock entry', ({ bump }) => ({ 'Cargo.lock': bump['Cargo.lock'].replace('\n[[package]]\nname = "member"\nversion = "1.1.0"\n', '') })],
  ['changelog edit', () => ({ 'CHANGELOG.md': '# 1.1.0\n' })],
]) {
  test(`a workspace version bump with a ${name} still gets the full manifest gate`, (t) => {
    const repo = versionWorkspace(t);
    const after = repo.commit({ ...repo.bump, ...change(repo) });
    const decision = repo.classify({ before: repo.before, after, ref: 'refs/heads/main' });
    assert.equal(decision.version_parent, '');
    assert.equal(decision.tier, 'full');
    assert.deepEqual(scopes(decision), [true, true, true, false]);
    assert.equal(decision.matrix.include.length, 3);
  });
}

test('release build workflow changes select real packaging validation, not unrelated Rust CI', (t) => {
  const { repo, event, merge } = pullRequest(t, {
    files: { '.github/workflows/release-build.yml': 'name: Production' }, draft: false,
  });
  assert.deepEqual(scopes(repo.classify(event, merge, 'pull_request')), [false, false, false, true]);
});

test('only Markdown inside a named project skill can lighten a mixed change', () => {
  const { classify } = require('./ci-changes.cjs');
  const notes = '.agent/skills/build/references/deep/guide.md';
  for (const input of ['.agent/policy.md', '.agent/skills/build/input.json', '.agent/skills/build/tool.cjs',
    '.agent/skills/build/SKILL.md.bak', '.agent/skills/build/helpXmd', '.agent/skills/README.md']) {
    assert.deepEqual(scopes(classify([notes, 'website/package.json', input])), [true, true, true, false], input);
  }
});

for (const [name, files, expected] of [
  ['GUI changes keep both desktop platforms', { 'src/ui/app.rs': 'fn ui() {}' }, [true, false, false, false]],
  ['foundation integration tests still run on all test platforms', { 'crates/lyrel-foundation/tests/session.rs': 'fn test() {}' }, [true, true, false, false]],
  ['foundation changes validate all test consumers without rebuilding the standalone server', { 'crates/lyrel-foundation/src/core/config.rs': 'pub struct Config;' }, [true, true, false, false]],
  ['wire changes validate all test consumers without rebuilding the standalone server', { 'crates/lyrel-wire/src/push.rs': 'pub const VERSION: u16 = 4;' }, [true, true, false, false]],
  ['runtime source changes rebuild the headless deliverable and test consumers', { 'crates/lyrel-runtime/src/main.rs': 'fn main() {}' }, [true, true, true, false]],
  ['CLI changes do not rebuild the standalone server', { 'crates/lyrel-cli/src/main.rs': 'fn main() {}' }, [true, true, false, false]],
  ['pure documentation PRs retain only preflight', { 'docs/start.mdx': '# Guide', 'CHANGELOG.md': '# Changes' }, [false, false, false, false]],
  ['benchmark documentation PRs retain only preflight', { 'scripts/bench/workbench-coverage.md': '# Coverage' }, [false, false, false, false]],
  ['benchmark script changes still validate the test platforms', { 'scripts/bench/run_one.sh': 'exit 1' }, [true, true, false, false]],
  ['embedded license changes validate every test platform', { LICENSE: 'license' }, [true, true, false, false]],
  ['lockfile changes rebuild every Rust target', { 'Cargo.lock': '# lock' }, [true, true, true, false]],
  ['CLI manifests can alter workspace resolution and require all Rust targets', { 'crates/lyrel-cli/Cargo.toml': '[package]\nname = "lyrel-cli"' }, [true, true, true, false]],
  ['embedded skill guides are build inputs even when changed with project notes', { 'skills/lyrel/references/commands.md': '# Commands', '.agent/skills/build/SKILL.md': '# Build' }, [true, true, false, false]],
  ['shared binary assertions also validate the release pipeline', { '.github/scripts/assert-static.sh': 'exit 1' }, [true, true, true, true]],
  ['Mach-O assertions validate the standalone server and release packaging', { '.github/scripts/assert-macho.sh': 'exit 1' }, [true, true, true, true]],
  ['standalone macOS runtime build changes trigger server validation', { '.github/scripts/build-macos-runtime.sh': 'exit 1' }, [true, false, true, false]],
  ['desktop SDK selection also validates release packaging', { '.github/scripts/select-macos-sdk.sh': 'exit 1' }, [true, false, false, true]],
  ['project skill markdown uses preflight', { '.agent/skills/build/SKILL.md': '# Build', '.agent/skills/build/references/linux.md': '# Linux' }, [false, false, false, false]],
  ['executable skill resources select both test platforms', { '.agent/skills/build/scripts/check.sh': 'exit 1' }, [true, true, false, false]],
  ['other agent configuration selects both test platforms', { '.agent/config.json': '{}' }, [true, true, false, false]],
  ['a sibling of the project skills directory is a build input', { '.agent/skills-next/example/SKILL.md': '# Guide' }, [true, true, false, false]],
  ['the plural agents directory is a build input', { '.agents/skills/example/SKILL.md': '# Guide' }, [true, true, false, false]],
  ['documentation site content is not a build input', { 'website/astro.config.mjs': 'export default {}', 'website/package-lock.json': '{}', 'website/src/content/docs/guide/index.mdx': '# Guide' }, [false, false, false, false]],
  ['the documentation deployment workflow is not a build input', { '.github/workflows/docs.yml': 'name: Docs' }, [false, false, false, false]],
  ['documentation site changes do not mask Rust code changes', { 'website/src/content/docs/cli/overview.mdx': '# CLI', 'src/ui/app.rs': 'fn ui() {}' }, [true, false, false, false]],
  ['crate notices are not build inputs', { 'crates/lyrel-foundation/NOTICE.md': 'notice' }, [false, false, false, false]],
  ['the GUI-free document crate is validated on Linux too', { 'crates/lyrel-document/src/lib.rs': 'pub fn model() {}' }, [true, true, false, false]],
  ['the standalone updater crate stays on the desktop platforms', { 'crates/lyrel-updater/src/windows.rs': 'pub fn run() {}' }, [true, false, false, false]],
  ['shared desktop foundation source stays on the desktop platforms', { 'crates/lyrel-ui-base/src/host_ops.rs': 'pub fn run() {}' }, [true, false, false, false]],
  ['future desktop UI sub-crates stay on the desktop platforms', { 'crates/lyrel-terminal/src/lib.rs': 'pub fn model() {}' }, [true, false, false, false]],
  ['editor workbench source stays on the desktop platforms', { 'crates/lyrel-workbench-editor/src/lib.rs': 'pub fn model() {}' }, [true, false, false, false]],
  ['native markdown editor source stays on the desktop platforms', { 'crates/lyrel-markdown-editor/src/lib.rs': 'pub fn model() {}' }, [true, false, false, false]],
  ['desktop foundation manifests can alter workspace resolution and require all Rust targets', { 'crates/lyrel-ui-base/Cargo.toml': '[package]\nname = "lyrel-ui-base"' }, [true, true, true, false]],
  ['shared test-support fixtures rebuild the headless consumers too', { 'crates/lyrel-test-support/src/pty.rs': 'pub fn pty_sender() {}' }, [true, true, false, false]],
  ['the GUI-free insights crate is validated on desktop and Linux headless', { 'crates/lyrel-insights/src/statistics/mod.rs': 'pub fn scan() {}' }, [true, true, false, false]],
  ['cargo configuration changes rebuild every Rust target', { '.cargo/config.toml': '[target.x86_64-unknown-linux-gnu]\n' }, [true, true, true, false]],
]) {
  test(name, (t) => {
    const { repo, event, merge } = pullRequest(t, { files, draft: false });
    const result = repo.classify(event, merge, 'pull_request');
    assert.deepEqual(scopes(result), expected);
    const macosOnly = Object.keys(files).every(f =>
      /^crates\/lyrel-updater\/src\/macos[^/]*\.rs$/.test(f) ||
      /^\.github\/scripts\/[^/]*macos[^/]*\.sh$/.test(f));
    const expectedTargets = !expected[0]
      ? []
      : macosOnly
        ? ['aarch64-apple-darwin']
        : ['aarch64-apple-darwin', 'x86_64-pc-windows-msvc', ...(expected[1] ? ['x86_64-unknown-linux-gnu'] : [])];
    assert.deepEqual(result.matrix.include.map(row => row.target), expectedTargets);
  });
}

test('moving source into documentation still validates its deletion', (t) => {
  const repo = repository(t);
  repo.git('mv', 'src/main.rs', 'docs/former-source.md');
  repo.git('commit', '--quiet', '-m', 'move source');
  const after = repo.git('rev-parse', 'HEAD');
  assert.deepEqual(scopes(repo.classify({ before: repo.before, after })), [true, false, true, false]);
});

test('PR classification includes the whole tested merge instead of only its last source commit', (t) => {
  const repo = repository(t);
  repo.git('checkout', '--quiet', '-b', 'feature');
  repo.commit({ 'crates/lyrel-foundation/src/lib.rs': 'pub fn changed() {}' });
  const head = repo.commit({ 'docs/start.mdx': '# Final docs' });
  repo.git('checkout', '--quiet', 'main');
  const base = repo.commit({ 'README.md': '# Main changes' });
  repo.git('merge', '--quiet', '--no-ff', 'feature', '-m', 'test merge');
  const merge = repo.git('rev-parse', 'HEAD');
  assert.deepEqual(scopes(repo.classify({ pull_request: { base: { sha: base }, head: { sha: head } } }, merge, 'pull_request')),
    [true, true, false, false]);
});

test('a PR merge ref based on an advanced target excludes the target-only packaging changes', (t) => {
  const repo = repository(t);
  repo.git('checkout', '--quiet', '-b', 'feature');
  const head = repo.commit({ 'crates/lyrel-runtime/src/main.rs': 'fn main() {}' });
  repo.git('checkout', '--quiet', 'main');
  const base = repo.commit({ '.github/workflows/release-build.yml': 'name: Target-only packaging change' });
  repo.git('update-ref', 'refs/remotes/origin/main', base);
  repo.git('merge', '--quiet', '--no-ff', 'feature', '-m', 'test merge');
  const merge = repo.git('rev-parse', 'HEAD');
  const classify = (base) => repo.classify({ pull_request: { base, head: { sha: head } } }, merge, 'pull_request');

  assert.deepEqual(scopes(classify({ ref: 'main', sha: repo.before })), [true, true, true, false]);

  // An unrelated checkout first parent or a rewritten target still fails closed.
  assert.deepEqual(scopes(classify({ ref: 'main', sha: head })), [true, true, true, true]);
  repo.git('update-ref', 'refs/remotes/origin/main', repo.before);
  assert.deepEqual(scopes(classify({ ref: 'main', sha: repo.before })), [true, true, true, true]);
});

test('unavailable, rewritten, mismatched, or manually selected ranges fall back to full validation', (t) => {
  const repo = repository(t);
  const after = repo.commit({ 'docs/start.mdx': '# Docs' });
  for (const event of [
    { before: '0'.repeat(40), after },
    { before: 'f'.repeat(40), after },
    { before: repo.before, after, forced: true },
    { before: repo.before, after: repo.before },
  ]) assert.deepEqual(scopes(repo.classify(event)), [true, true, true, true]);
  // 手动 dispatch 默认 scope=ci：完整矩阵照跑，但不再顺带打包发行产物。
  assert.deepEqual(scopes(repo.classify({}, after, 'workflow_dispatch')), [true, true, true, false]);
  assert.deepEqual(scopes(repo.classify({ inputs: { scope: 'full' } }, after, 'workflow_dispatch')), [true, true, true, true]);
  assert.deepEqual(scopes(repo.classify({ before: repo.before, after }, repo.before)), [true, true, true, true]);
  assert.deepEqual(scopes(repo.classify({ pull_request: { base: { sha: repo.before }, head: { sha: after } } }, after, 'pull_request')),
    [true, true, true, true]);
  const pr = repo.classify({ action: 'synchronize', pull_request: {
    draft: true, labels: [], base: { sha: repo.before }, head: { sha: after },
  } }, after, 'pull_request');
  assert.deepEqual(scopes(pr), [true, true, true, true]);
  assert.equal(pr.fail_fast, false);
});

test('draft pull requests only run the fast Windows and Linux tier', (t) => {
  const { repo, event, merge } = pullRequest(t, { files: { 'Cargo.toml': '[workspace]\n' }, draft: true });
  const result = repo.classify(event, merge, 'pull_request');
  // Cargo 变更仍然覆盖桌面与 Linux，但快速层不跑 macOS、server 与发行打包。
  assert.deepEqual(scopes(result), [true, true, false, false]);
  assert.equal(result.tier, 'fast');
  assert.equal(result.fail_fast, true);
  assert.equal(result.production, false);
  assert.deepEqual(result.matrix.include.map(row => row.target),
    ['x86_64-pc-windows-msvc', 'x86_64-unknown-linux-gnu']);
});

test('ready pull requests run the full three-platform gate', (t) => {
  const { repo, event, merge } = pullRequest(t, { files: { 'Cargo.toml': '[workspace]\n' }, draft: false });
  const result = repo.classify(event, merge, 'pull_request');
  assert.deepEqual(scopes(result), [true, true, true, false]);
  assert.equal(result.tier, 'full');
  assert.equal(result.fail_fast, false);
  assert.equal(result.production, false);
  assert.deepEqual(result.matrix.include.map(row => row.target),
    ['aarch64-apple-darwin', 'x86_64-pc-windows-msvc', 'x86_64-unknown-linux-gnu']);
});

test('a missing draft flag is treated as ready instead of silently downgrading', (t) => {
  const { repo, event, merge } = pullRequest(t, { files: { 'src/app.rs': 'fn app() {}' } });
  const result = repo.classify(event, merge, 'pull_request');
  assert.equal(result.tier, 'full');
  assert.deepEqual(result.matrix.include.map(row => row.target),
    ['aarch64-apple-darwin', 'x86_64-pc-windows-msvc']);
});

test('the ci:full label escalates a draft without waiting for review', (t) => {
  const { repo, event, merge } = pullRequest(t, {
    files: { 'src/app.rs': 'fn app() {}' },
    draft: true,
    labels: [{ name: 'ci:full' }],
    action: 'labeled',
    label: 'ci:full',
  });
  const result = repo.classify(event, merge, 'pull_request');
  assert.equal(result.tier, 'full');
  assert.equal(result.fail_fast, false);
  assert.deepEqual(scopes(result), [true, false, false, false]);
  assert.deepEqual(result.matrix.include.map(row => row.target),
    ['aarch64-apple-darwin', 'x86_64-pc-windows-msvc']);
});

test('an unrelated label never starts heavy validation', (t) => {
  const { repo, event, merge } = pullRequest(t, {
    files: { 'Cargo.toml': '[workspace]\n' },
    draft: false,
    action: 'labeled',
    label: 'documentation',
  });
  const result = repo.classify(event, merge, 'pull_request');
  assert.deepEqual(scopes(result), [false, false, false, false]);
  assert.deepEqual(result.matrix.include, []);
});

test('main pushes keep the standalone server evidence even for preflight-only changes', (t) => {
  const repo = repository(t);
  const after = repo.commit({ 'scripts/bench/workbench-coverage.md': '# Coverage' });
  const result = repo.classify({ before: repo.before, after });
  assert.deepEqual(scopes(result), [false, false, true, false]);
  assert.deepEqual(result.matrix.include, []);
  assert.equal(result.fail_fast, false);
  assert.equal(result.production, true);
  assert.equal(result.tier, 'full');
});

test('PR package selection narrows leaf and mid-layer crates via dynamic reverse-dependency DAG', () => {
  const { selectPackages } = require(script);

  const rootOnly = selectPackages(['src/ui/settings/mod.rs'], { allowNarrow: true });
  assert.equal(rootOnly.desktop_packages, '-p lyrel');
  assert.equal(rootOnly.desktop_features, 'lyrel/native-markdown-tests,lyrel/test-support');
  assert.equal(rootOnly.run_native_md, false);
  assert.equal(rootOnly.run_native_term, false);
  assert.equal(rootOnly.run_cli_e2e, false);

  const termChange = selectPackages(['crates/lyrel-terminal/src/view.rs'], { allowNarrow: true });
  assert.equal(termChange.desktop_packages, '-p lyrel-terminal -p lyrel');
  assert.equal(termChange.run_native_term, true);
  assert.equal(termChange.run_native_md, false);
  assert.equal(termChange.run_cli_e2e, false);

  // Runtime subprocess edges: lyrel-runtime must pull in lyrel-host, lyrel-cli, lyrel, lyrel-updater.
  const runtimeTestChange = selectPackages(['crates/lyrel-runtime/tests/native_ssh.rs'], { allowNarrow: true });
  const runtimeDesktopPkgs = runtimeTestChange.desktop_packages.split(' ').filter(p => p !== '-p');
  for (const expected of ['lyrel-runtime', 'lyrel-host', 'lyrel-cli', 'lyrel', 'lyrel-updater']) {
    assert.ok(runtimeDesktopPkgs.includes(expected), `expected ${expected} in ${runtimeTestChange.desktop_packages}`);
  }
  assert.equal(runtimeTestChange.desktop_features, 'lyrel/native-markdown-tests,lyrel/test-support');
  const runtimeLinuxPkgs = runtimeTestChange.linux_packages.split(' ').filter(p => p !== '-p');
  assert.ok(runtimeLinuxPkgs.includes('lyrel-runtime'));
  assert.ok(runtimeLinuxPkgs.includes('lyrel-host'));
  assert.ok(runtimeLinuxPkgs.includes('lyrel-cli'));
  assert.ok(runtimeTestChange.linux_features.includes('lyrel-host/remote-install'));
  assert.equal(runtimeTestChange.run_cli_e2e, true);

  // lyrel-holder -> lyrel-runtime -> lyrel-host, lyrel-cli, lyrel, lyrel-updater.
  const holderChange = selectPackages(['crates/lyrel-holder/src/lib.rs'], { allowNarrow: true });
  assert.ok(holderChange.desktop_packages.includes('-p lyrel-runtime'));
  assert.ok(holderChange.desktop_packages.includes('-p lyrel-host'));
  assert.ok(holderChange.desktop_packages.includes('-p lyrel'));

  // lyrel-vt -> lyrel-runtime -> lyrel triggers run_native_term.
  const vtChange = selectPackages(['crates/lyrel-vt/src/lib.rs'], { allowNarrow: true });
  assert.ok(vtChange.desktop_packages.includes('-p lyrel-runtime'));
  assert.ok(vtChange.desktop_packages.includes('-p lyrel'));
  assert.equal(vtChange.run_native_term, true);
  assert.equal(vtChange.run_native_md, false);

  // Native markdown & terminal trigger paths on current tree layout.
  const blockViewChange = selectPackages(['src/ui/block_view.rs'], { allowNarrow: true });
  assert.equal(blockViewChange.run_native_md, true);
  assert.equal(blockViewChange.run_native_term, true);

  const blockDiffChange = selectPackages(['src/ui/block_diff.rs'], { allowNarrow: true });
  assert.equal(blockDiffChange.run_native_md, true);
  assert.equal(blockDiffChange.run_native_term, false);

  const appChange = selectPackages(['src/ui/app.rs'], { allowNarrow: true });
  assert.equal(appChange.run_native_md, true);
  assert.equal(appChange.run_native_term, true);

  const termViewChange = selectPackages(['src/ui/terminal_view/connection.rs'], { allowNarrow: true });
  assert.equal(termViewChange.run_native_term, true);
  assert.equal(termViewChange.run_native_md, false);

  const nativeMdTestChange = selectPackages(['tests/native_markdown.rs'], { allowNarrow: true });
  assert.equal(nativeMdTestChange.desktop_packages, '-p lyrel');
  assert.equal(nativeMdTestChange.run_native_md, true);
  assert.equal(nativeMdTestChange.run_native_term, false);

  const nativeMdDirChange = selectPackages(['tests/native_markdown/cases.rs'], { allowNarrow: true });
  assert.equal(nativeMdDirChange.desktop_packages, '-p lyrel');
  assert.equal(nativeMdDirChange.run_native_md, true);
  assert.equal(nativeMdDirChange.run_native_term, false);

  const nativeTermDirChange = selectPackages(['tests/native_terminal/cases.rs'], { allowNarrow: true });
  assert.equal(nativeTermDirChange.desktop_packages, '-p lyrel');
  assert.equal(nativeTermDirChange.run_native_term, true);
  assert.equal(nativeTermDirChange.run_native_md, false);

  const docChange = selectPackages(['crates/lyrel-document/src/lib.rs'], { allowNarrow: true });
  assert.equal(docChange.linux_packages, '-p lyrel-document');
  assert.equal(docChange.linux_features, 'lyrel-document/formats,lyrel-document/test-fixtures');
  assert.equal(docChange.run_native_md, true);

  const insightsChange = selectPackages(['crates/lyrel-insights/src/lib.rs'], { allowNarrow: true });
  assert.equal(insightsChange.linux_packages, '-p lyrel-insights');
  assert.equal(insightsChange.linux_features, 'lyrel-insights/test-support');

  const coreChange = selectPackages(['crates/lyrel-foundation/src/lib.rs'], { allowNarrow: true });
  assert.ok(coreChange.desktop_packages.includes('-p lyrel-foundation'));
  assert.ok(coreChange.desktop_packages.includes('-p lyrel-runtime'));
  assert.ok(coreChange.desktop_packages.includes('-p lyrel-host'));
  assert.ok(coreChange.desktop_packages.includes('-p lyrel'));
  assert.equal(coreChange.desktop_features, 'lyrel/native-markdown-tests,lyrel/test-support');
  assert.ok(coreChange.linux_features.includes('lyrel-host/remote-install'));
  assert.ok(coreChange.linux_features.includes('lyrel-insights/test-support'));
  assert.equal(coreChange.run_cli_e2e, true);

  const manifestChange = selectPackages(['Cargo.toml'], { allowNarrow: true });
  assert.equal(manifestChange.desktop_packages, '--workspace');

  const mainPush = selectPackages(['src/ui/settings/mod.rs'], { allowNarrow: false });
  assert.equal(mainPush.desktop_packages, '--workspace');
});

test('Windows-only and macOS-only paths narrow the CI matrix to their target OS', (t) => {
  for (const files of [
    { 'crates/lyrel-conpty/src/lib.rs': 'pub fn pin() {}' },
    { 'src/ui/browser/surface/windows_host.rs': 'pub fn host() {}' },
    { 'scripts/cargo-windows.ps1': '# ps1' },
    { 'scripts/prepare-conpty.ps1': '# ps1' },
  ]) {
    const { repo, event, merge } = pullRequest(t, { files, draft: false });
    const result = repo.classify(event, merge, 'pull_request');
    assert.deepEqual(result.matrix.include.map(row => row.runner), ['windows-latest'], JSON.stringify(files));
  }

  for (const files of [
    { 'crates/lyrel-updater/src/macos.rs': 'pub fn update() {}' },
    { '.github/scripts/select-macos-sdk.sh': '# sh' },
  ]) {
    const { repo, event, merge } = pullRequest(t, { files, draft: false });
    const result = repo.classify(event, merge, 'pull_request');
    assert.deepEqual(result.matrix.include.map(row => row.runner), ['macos-15'], JSON.stringify(files));
  }

  // Manifest changes under crates/lyrel-conpty still trigger all platforms.
  const { repo, event, merge } = pullRequest(t, {
    files: { 'crates/lyrel-conpty/Cargo.toml': '[package]\nname = "lyrel-conpty"' },
    draft: false,
  });
  const manifestResult = repo.classify(event, merge, 'pull_request');
  assert.equal(manifestResult.matrix.include.length, 3);
});

test('merge_group events validate changed scopes without release packaging', (t) => {
  const repo = repository(t);
  const head = repo.commit({ 'crates/lyrel-cli/src/main.rs': 'fn main() {}' });
  const result = repo.classify(
    { merge_group: { base_sha: repo.before, head_sha: head } },
    head,
    'merge_group',
  );
  assert.deepEqual(scopes(result), [true, true, false, false]);
  assert.equal(result.tier, 'full');
  assert.equal(result.production, false);
  assert.equal(result.matrix.include.length, 3);
  assert.equal(result.desktop_packages, '-p lyrel-cli');

  // Incomplete merge_group payload fails closed (still without packaging).
  const fallback = repo.classify({ merge_group: { base_sha: '0'.repeat(40), head_sha: head } }, head, 'merge_group');
  assert.deepEqual(scopes(fallback), [true, true, true, false]);
});

test('anti-rot: classifier hardcoded paths exist in repo and dynamic DAG covers all workspace members', () => {
  const { CLASSIFIER_STATIC_PATHS, buildReverseDeps } = require(script);
  const repoRoot = path.resolve(__dirname, '../..');
  for (const relPath of CLASSIFIER_STATIC_PATHS) {
    const normalized = relPath.endsWith('/') ? relPath.slice(0, -1) : relPath;
    assert.ok(
      existsSync(path.join(repoRoot, normalized)),
      `classifier path does not exist in repository: ${relPath}`,
    );
  }
  const metadata = JSON.parse(execFileSync(
    'cargo',
    ['metadata', '--format-version', '1', '--locked', '--offline', '--no-deps'],
    { cwd: repoRoot, encoding: 'utf8' },
  ));
  const memberIds = new Set(metadata.workspace_members);
  const memberNames = metadata.packages.filter(p => memberIds.has(p.id)).map(p => p.name).sort();
  const reverseDeps = buildReverseDeps(repoRoot);
  assert.equal(memberNames.length, 24);
  assert.deepEqual(Object.keys(reverseDeps).sort(), memberNames);
  assert.ok(reverseDeps['lyrel-runtime'].includes('lyrel'));
  assert.ok(reverseDeps['lyrel-runtime'].includes('lyrel-host'));

  const { selectPackages } = require(script);
  const sqliteSelection = selectPackages(['crates/lyrel-sqlite/src/lib.rs'], {
    allowNarrow: true,
    reverseDeps,
  });
  assert.ok(
    sqliteSelection.linux_packages.includes('-p lyrel-sqlite'),
    `expected lyrel-sqlite in linux_packages, got: ${sqliteSelection.linux_packages}`,
  );
});
