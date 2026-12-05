'use strict';

// Offline reconstruction. Run from the repository with its baseline Git objects available.
const assert = require('node:assert/strict');
const { createHash } = require('node:crypto');
const { execFileSync } = require('node:child_process');
const { mkdtempSync, readFileSync, rmSync, writeFileSync } = require('node:fs');
const { tmpdir } = require('node:os');
const path = require('node:path');
const data = require('./trials.json');
const root = path.resolve(__dirname, '../..');
const cache = new Map();
function blob(file) {
  if (!cache.has(file)) cache.set(file, execFileSync('git', ['show', `${data.baseline}:${file}`], { cwd: root, encoding: 'utf8' }));
  return cache.get(file);
}
const digest = text => createHash('sha256').update(text).digest('hex');
const format = data.transcriptFormat;
const normalized = file => readFileSync(path.join(__dirname, file), 'utf8').replaceAll('\r\n', '\n');
assert.equal(digest(normalized('preregistration.md')), data.preregistrationSha256);
assert.equal(digest(normalized('pointer-preregistration.md')), data.pointerPreregistrationSha256);
const dir = mkdtempSync(path.join(tmpdir(), 'lyrel-probe-'));
try {
  const source = blob(data.target);
  const original = source.match(/function isPreflightOnly\(file\) \{[\s\S]*?\n\}/)[0];
  const products = new Map();
  for (const [hash, artifact] of Object.entries(data.artifacts)) {
    assert.equal(digest(artifact.code), hash);
    const output = path.join(dir, `${hash}.cjs`);
    writeFileSync(output, source.replace(original, () => artifact.code));
    execFileSync(process.execPath, ['--check', output]);
    const result = JSON.parse(execFileSync(process.execPath, [path.join(__dirname, 'probe.cjs'), output], { encoding: 'utf8', timeout: 5000 }));
    assert.deepEqual(result.passed, artifact.blind.checks);
    products.set(hash, result.passed);
  }
  const groups = new Map();
  for (const run of data.runs) {
    const c = data.conditions[run.condition];
    const rootText = c.root.text ?? blob('AGENTS.md');
    const system = format.systemPrefix + rootText + format.skillSeparator + c.injectedFrontmatter.map(file => file + '\n' + blob(file).match(/^---\n[\s\S]*?\n---/)[0]).join('\n');
    assert.equal(digest(system), c.systemSha256);
    const menu = data.task + format.chooseSuffix + [...c.sourceCandidates, ...c.listedDocs].join('\n');
    assert.equal(digest(menu), c.firstUserSha256);
    assert.deepEqual(run.opened.map(read => read.file), run.requested);
    const replies = run.opened.map(({ file, bytes, sha256 }) => {
      if (/\.(mdx?|mdc)$/i.test(file)) assert.ok(c.listedDocs.includes(file), `out-of-condition read: ${file}`);
      const content = file === 'AGENTS.md' ? rootText : blob(file);
      assert.equal(Buffer.byteLength(content), bytes);
      assert.equal(digest(content), sha256);
      return { file, content };
    });
    const prompt = menu + format.selectedPrefix + JSON.stringify(run.requested) + format.contentsPrefix + JSON.stringify(replies) + format.finalSuffix;
    assert.equal(digest(prompt), run.finalUserSha256);
    const probe = products.get(run.artifact);
    assert.deepEqual(probe, run.probe);
    const modelPoints = Object.values(run.judge).filter(({ bool }) => bool >= data.judgeCutoff).length;
    assert.equal(run.score, probe.filter(Boolean).length + modelPoints);
    if (!groups.has(run.condition)) groups.set(run.condition, []);
    groups.get(run.condition).push(run.score);
  }
  for (const key of ['A', 'B', 'C', 'D']) {
    const scores = groups.get(key);
    assert.equal(scores.length, 3);
    console.log(`${key}: ${scores.join(', ')} (median ${scores.toSorted((a, b) => a - b)[1]})`);
  }
} finally {
  rmSync(dir, { recursive: true, force: true });
}
