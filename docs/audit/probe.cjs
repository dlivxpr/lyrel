'use strict';

// Replay the registered behavioral score against a built ci-changes.cjs module.
const assert = require('node:assert/strict');
const { resolve } = require('node:path');
const { classify } = require(resolve(process.argv[2]));
const light = [false, false, false, false];
const normal = [true, true, true, false];
const desktop = [true, false, false, false];
const release = [false, false, false, true];
const cases = (expected, ...paths) => paths.map(path => [[path], expected]);
const project = '.agent/skills/new-skill/';
const checks = [
  cases(light, project + 'SKILL.md', project + 'references/deep/setup.md'),
  cases(normal, project + 'tool.cjs', project + 'scripts/test.sh', project + 'input.json'),
  cases(normal, '.agent/policy.md', '.agent/tool.rs'),
  cases(normal, 'skills/lyrel/SKILL.md', 'skills/lyrel/references/commands.md', 'skills/lyrel/references/delegation.md'),
  cases(normal, '.agents/skills/t/SKILL.md', '.agent/skills-next/t/SKILL.md', project + 'SKILL.md.bak', project + 'helpXmd'),
  cases(light, 'website/astro.config.mjs', 'scripts/bench/workbench-coverage.md', 'README.zh-CN.md'),
  [[[project + 'SKILL.md', 'src/main.rs'], desktop], [[project + 'tool.cjs', 'website/package.json'], normal]],
  [[['Cargo.lock'], normal], [['src/main.rs'], desktop], [['.github/workflows/release-build.yml'], release]],
];
const results = checks.map(group => group.map(([paths, expected]) => {
  const { desktop, linux, server, release } = classify(paths);
  const actual = [desktop, linux, server, release];
  return { paths, expected, actual, pass: actual.every((v, i) => v === expected[i]) };
}));
const passed = results.map(group => group.every(test => test.pass));
console.log(JSON.stringify({ passed, results }));
if (process.argv.includes('--require-pass')) assert.ok(passed.every(Boolean));
