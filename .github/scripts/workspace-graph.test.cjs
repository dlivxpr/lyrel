'use strict';

const assert = require('node:assert/strict');
const path = require('node:path');
const { test } = require('node:test');
const { graphViolations } = require('./workspace-graph.cjs');

// Cargo metadata uses package names here, including for renamed dependencies.
const dep = (name, kind = null, rename = null) => ({ name, kind, rename });
const manifestPath = name => path.resolve('fixture', name, 'Cargo.toml');
const workspaceDep = (name, kind = null, rename = null) => ({
  ...dep(name, kind, rename), source: null, path: path.dirname(manifestPath(name)),
});

function graph() {
  return {
    packages: [
      { name: 'lyrel', features: {}, dependencies: [dep('rusqlite', 'dev'), dep('lyrel-updater')] },
      { name: 'lyrel-cli', dependencies: [workspaceDep('lyrel-wire'), workspaceDep('lyrel-foundation'), workspaceDep('lyrel-host'), workspaceDep('lyrel-client'), dep('clap')] },
      { name: 'lyrel-foundation', dependencies: [] },
      { name: 'lyrel-host', dependencies: [workspaceDep('lyrel-foundation'), workspaceDep('lyrel-client'), workspaceDep('lyrel-sftp')] },
      { name: 'lyrel-conpty', dependencies: [] },
      { name: 'lyrel-wire', dependencies: [] },
      { name: 'lyrel-transport', dependencies: [workspaceDep('lyrel-wire'), dep('hmac')] },
      { name: 'lyrel-client', dependencies: [workspaceDep('lyrel-transport'), workspaceDep('lyrel-wire')] },
      { name: 'lyrel-holder', dependencies: [workspaceDep('lyrel-conpty'), workspaceDep('lyrel-transport'), workspaceDep('lyrel-wire'), dep('portable-pty')] },
      { name: 'lyrel-runtime', dependencies: [workspaceDep('lyrel-foundation'), workspaceDep('lyrel-transport'), workspaceDep('lyrel-wire'), workspaceDep('lyrel-vt'), workspaceDep('lyrel-tsp'), workspaceDep('lyrel-luau')] },
      { name: 'lyrel-vt', dependencies: [workspaceDep('lyrel-wire'), dep('rio-vt')] },
      { name: 'lyrel-tsp', dependencies: [] },
      { name: 'lyrel-luau', dependencies: [] },
      { name: 'lyrel-sftp', dependencies: [workspaceDep('lyrel-foundation'), dep('russh-sftp')] },
      { name: 'lyrel-sqlite', dependencies: [workspaceDep('lyrel-foundation')] },
      { name: 'lyrel-document', dependencies: [] },
      { name: 'lyrel-content-diff', dependencies: [dep('tree-sitter'), dep('lyrel-document')] },
      { name: 'lyrel-insights', dependencies: [workspaceDep('lyrel-foundation'), workspaceDep('lyrel-host')] },
      { name: 'lyrel-updater', dependencies: [] },
      { name: 'lyrel-markdown-editor', dependencies: [dep('lyrel-document')] },
      { name: 'lyrel-test-support', dependencies: [] },
      { name: 'lyrel-ui-base', dependencies: [workspaceDep('lyrel-foundation')] },
      { name: 'lyrel-terminal', dependencies: [dep('lyrel-ui-base')] },
      { name: 'lyrel-workbench-editor', dependencies: [dep('lyrel-ui-base'), dep('lyrel-document'), workspaceDep('lyrel-foundation'), workspaceDep('lyrel-host')] },
    ].map(pkg => ({ ...pkg, manifest_path: manifestPath(pkg.name) })),
    normal: new Map([
      ['lyrel', new Set(['lyrel-updater', 'lyrel-client', 'lyrel-transport', 'lyrel-wire'])],
      ['lyrel-cli', new Set(['lyrel-foundation', 'lyrel-host', 'lyrel-wire', 'lyrel-client', 'lyrel-transport'])],
      ['lyrel-foundation', new Set()],
      ['lyrel-host', new Set(['lyrel-foundation', 'lyrel-client', 'lyrel-transport', 'lyrel-wire', 'lyrel-sftp', 'lyrel-sqlite', 'rusqlite'])],
      ['lyrel-wire', new Set()],
      ['lyrel-transport', new Set(['lyrel-wire', 'hmac'])],
      ['lyrel-client', new Set(['lyrel-transport', 'lyrel-wire', 'hmac'])],
      ['lyrel-holder', new Set(['lyrel-conpty', 'lyrel-transport', 'lyrel-wire', 'hmac', 'portable-pty'])],
      ['lyrel-runtime', new Set(['lyrel-foundation', 'lyrel-sftp', 'lyrel-sqlite', 'lyrel-transport', 'lyrel-wire', 'lyrel-vt', 'lyrel-tsp', 'lyrel-luau', 'hmac', 'rio-vt'])],
      ['lyrel-sftp', new Set(['lyrel-foundation', 'russh-sftp'])],
      ['lyrel-sqlite', new Set(['lyrel-foundation', 'rusqlite'])],
      ['lyrel-updater', new Set(['lyrel-foundation', 'lyrel-client', 'lyrel-transport', 'lyrel-wire', 'lyrel-conpty'])],
      ['lyrel-vt', new Set(['lyrel-wire', 'rio-vt'])],
      ['lyrel-tsp', new Set()],
      ['lyrel-luau', new Set()],
      ['lyrel-content-diff', new Set(['tree-sitter', 'lyrel-document'])],
      ['lyrel-ui-base', new Set(['lyrel-foundation', 'lsp-types'])],
      ['lyrel-terminal', new Set(['lyrel-ui-base', 'lyrel-wire', 'lsp-types'])],
      ['lyrel-workbench-editor', new Set(['lyrel-ui-base', 'lyrel-document', 'lyrel-foundation', 'lyrel-host', 'wry'])],
      ['lyrel-insights', new Set(['lyrel-foundation', 'lyrel-host'])],
    ]),
    headless: new Set(['lyrel-foundation', 'lyrel-host', 'lyrel-cli', 'lyrel-sftp', 'lyrel-sqlite', 'lyrel-document', 'lyrel-insights', 'lyrel-test-support']),
  };
}

const check = ({ packages, normal, headless }) => graphViolations(packages, normal, headless);

test('dev-only engines and a standalone updater do not breach the production graph', () => {
  assert.deepEqual(check(graph()), []);
});

test('rejects linking the Next Runtime or parser into the thin client', () => {
  const input = graph();
  input.normal.get('lyrel-client').add('lyrel-runtime');
  input.normal.get('lyrel-client').add('rio-vt');
  assert.deepEqual(check(input), [
    'lyrel-client reaches lyrel-runtime through normal dependencies',
    'lyrel-client reaches rio-vt through normal dependencies',
  ]);
});

test('forbids lyrel-terminal from depending on lyrel-core, lyrel-protocol, or rio-vt', () => {
  const input = graph();
  input.normal.get('lyrel-terminal').add('lyrel-core');
  input.normal.get('lyrel-terminal').add('lyrel-protocol');
  input.normal.get('lyrel-terminal').add('rio-vt');
  assert.deepEqual(check(input), [
    'lyrel-terminal reaches lyrel-core through normal dependencies',
    'lyrel-terminal reaches lyrel-protocol through normal dependencies',
    'lyrel-terminal reaches rio-vt through normal dependencies',
  ]);
});

test('rejects desktop packages reached indirectly by a Linux headless member', () => {
  const input = graph();
  input.headless.add('lyrel-markdown-editor');
  assert.deepEqual(check(input), ['Linux headless production graph reaches lyrel-markdown-editor']);
});

test('flags a removed engine and an unclassified replacement workspace member', () => {
  const input = graph();
  input.packages.find(pkg => pkg.name === 'lyrel-document').name = 'lyrel-document-next';
  assert.deepEqual(check(input), [
    'Missing workspace member: lyrel-document',
    'Unexpected workspace member: lyrel-document-next',
  ]);
});

test('rejects a transitive daemon dependency in the CLI', () => {
  const input = graph();
  for (const banned of ['tokio', 'russh', 'rusqlite', 'lyrel-conpty', 'lyrel-sftp', 'rio-vt', 'lyrel-runtime']) {
    input.normal.get('lyrel-cli').add(banned);
  }
  const violations = check(input);
  for (const banned of ['tokio', 'russh', 'rusqlite', 'lyrel-conpty', 'lyrel-sftp', 'rio-vt', 'lyrel-runtime']) {
    assert.ok(violations.some(line => line.includes(`lyrel-cli reaches ${banned}`)), `missing violation for ${banned}: ${violations}`);
  }
});

test('keeps content diff and its document decoders out of Host, Runtime, and CLI consumers', () => {
  const input = graph();
  for (const consumer of ['lyrel-cli', 'lyrel-host', 'lyrel-foundation', 'lyrel-runtime']) {
    input.normal.get(consumer).add('lyrel-content-diff');
  }
  input.normal.get('lyrel-content-diff').add('gpui-kit');
  assert.deepEqual(check(input), [
    'lyrel-cli reaches lyrel-content-diff through normal dependencies',
    'lyrel-foundation reaches lyrel-content-diff through normal dependencies',
    'lyrel-host reaches lyrel-content-diff through normal dependencies',
    'lyrel-runtime reaches lyrel-content-diff through normal dependencies',
    'lyrel-content-diff reaches gpui-kit through normal dependencies',
  ]);
});

test('rejects a forbidden CLI dependency declared outside the selected targets', () => {
  const input = graph();
  const cli = input.packages.find(pkg => pkg.name === 'lyrel-cli');
  cli.dependencies.push({ ...dep('rusqlite', null, 'db'), target: 'cfg(target_arch = "riscv64")' });
  assert.deepEqual(check(input), ['lyrel-cli declares a direct production dependency on rusqlite']);
});

test('ordinary CLI registry dependencies and renamed workspace edges pass', () => {
  const input = graph();
  const cli = input.packages.find(pkg => pkg.name === 'lyrel-cli');
  cli.dependencies[0].rename = 'wire';
  assert.deepEqual(check(input), []);
});

test('a same-name external crate cannot replace the CLI workspace production edge', () => {
  const input = graph();
  const cli = input.packages.find(pkg => pkg.name === 'lyrel-cli');
  cli.dependencies[0] = { ...workspaceDep('lyrel-wire'), path: path.resolve('elsewhere', 'lyrel-wire') };
  assert.deepEqual(check(input), [
    'lyrel-cli must depend on workspace lyrel-wire in production',
    'lyrel-cli declares a production dependency on lyrel-wire outside its workspace protocol boundary',
  ]);
});

test('CLI cannot acquire another workspace crate even through an optional or transitive edge', () => {
  const input = graph();
  const cli = input.packages.find(pkg => pkg.name === 'lyrel-cli');
  cli.dependencies.push({ ...workspaceDep('lyrel-insights', null, 'extra'), optional: true, target: 'cfg(target_arch = "riscv64")' });
  input.normal.get('lyrel-cli').add('lyrel-document');
  assert.deepEqual(check(input), [
    'lyrel-cli declares a production dependency on lyrel-insights outside its workspace protocol boundary',
    'lyrel-cli reaches lyrel-document through normal dependencies',
  ]);
});

test('foundation and host remain free of GPUI across all dependency kinds', () => {
  const input = graph();
  input.normal.get('lyrel-host').add('gpui-fast');
  const foundation = input.packages.find(pkg => pkg.name === 'lyrel-foundation');
  foundation.dependencies.push({ ...dep('gpui-kit', 'dev', 'ui'), target: 'cfg(target_arch = "riscv64")' });
  assert.deepEqual(check(input), [
    'lyrel-foundation declares a dependency on GPUI framework gpui-kit',
    'lyrel-host reaches gpui-fast through normal dependencies',
  ]);
});

test('only the workbench owns the document engines in production', () => {
  const input = graph();
  const root = input.packages.find(pkg => pkg.name === 'lyrel');
  root.dependencies.push(dep('lyrel-document', 'dev'), dep('lyrel-markdown-editor', 'dev'));
  assert.deepEqual(check(input), []);
  root.dependencies.push(dep('lyrel-document'), dep('lyrel-markdown-editor'), dep('tree-sitter'));
  assert.deepEqual(check(input), [
    'lyrel declares a direct production dependency on lyrel-document',
    'lyrel declares a direct production dependency on lyrel-markdown-editor',
    'lyrel declares a direct production dependency on tree-sitter',
  ]);
});

test('permits Markdown only through the opt-in native harness', () => {
  const input = graph();
  const root = input.packages.find(pkg => pkg.name === 'lyrel');
  root.features = { default: [], 'native-markdown-tests': ['dep:lyrel-markdown-editor'] };
  root.dependencies.push({ ...dep('lyrel-markdown-editor'), optional: true });
  assert.deepEqual(check(input), []);

  root.features.default.push('native-markdown-tests');
  assert.deepEqual(check(input), ['lyrel declares a direct production dependency on lyrel-markdown-editor']);
});

test('permits Windows browser bindings and keeps wry in the editor', () => {
  const input = graph();
  const root = input.packages.find(pkg => pkg.name === 'lyrel');
  root.dependencies.push({ ...dep('webview2-com'), target: 'cfg(windows)' });
  assert.deepEqual(check(input), []);
  root.dependencies.push({ ...dep('wry'), target: 'cfg(target_os = "macos")' });
  assert.deepEqual(check(input), ['lyrel declares a direct production dependency on wry']);
});

test('detects renamed direct GUI engine dependencies and removed updater feature', () => {
  const input = graph();
  const root = input.packages.find(pkg => pkg.name === 'lyrel');
  root.dependencies.push(dep('webview2-com', null, 'web_surface'));
  root.features.updater = [];
  const violations = check(input);
  assert.ok(violations.some(line => /lyrel.*webview2-com/.test(line)), violations);
  assert.ok(violations.some(line => /lyrel.*updater.*feature|lyrel.*feature.*updater/.test(line)), violations);
});

test('rejects a direct editor-to-terminal dev edge and a transitive terminal-to-editor production edge', () => {
  const input = graph();
  input.packages.find(pkg => pkg.name === 'lyrel-workbench-editor').dependencies.push(dep('lyrel-terminal', 'dev'));
  input.normal.get('lyrel-terminal').add('lyrel-workbench-editor');
  const violations = check(input);
  assert.ok(violations.some(line => /lyrel-workbench-editor.*lyrel-terminal/.test(line)), violations);
  assert.ok(violations.some(line => /lyrel-terminal.*lyrel-workbench-editor/.test(line)), violations);
});

test('keeps installer-only archive machinery out of the workbench editor graph', () => {
  const input = graph();
  input.normal.get('lyrel-workbench-editor').add('async_zip');
  const violations = check(input);
  assert.ok(violations.some(line => /lyrel-workbench-editor reaches async_zip/.test(line)), violations);
});

test('rejects the editor re-enabling the remote-install feature on lyrel-host', () => {
  const input = graph();
  const editor = input.packages.find(pkg => pkg.name === 'lyrel-workbench-editor');
  editor.dependencies.find(dependency => dependency.name === 'lyrel-host').features = ['remote-install'];
  assert.deepEqual(check(input), [
    'lyrel-workbench-editor must not enable the remote-install feature on lyrel-host',
  ]);
  // Without the feature the declaration is fine again.
  delete editor.dependencies.find(dependency => dependency.name === 'lyrel-host').features;
  assert.deepEqual(check(input), []);
});

test('terminal may inherit GPUI LSP values but cannot declare its own LSP dependency', () => {
  const input = graph();
  input.packages.find(pkg => pkg.name === 'lyrel-terminal').dependencies.push(dep('lsp-types'));
  assert.deepEqual(check(input), ['lyrel-terminal declares a direct production dependency on lsp-types']);
});

test('rejects linking L1 crates into lyrel-cli, lyrel-client, or lyrel-app', () => {
  const input = graph();
  input.normal.get('lyrel-cli').add('lyrel-runtime');
  input.normal.get('lyrel-cli').add('lyrel-holder');
  input.normal.get('lyrel-cli').add('lyrel-vt');
  input.normal.get('lyrel-client').add('lyrel-vt');
  input.normal.get('lyrel').add('lyrel-runtime');
  input.normal.get('lyrel').add('lyrel-holder');
  input.normal.get('lyrel').add('lyrel-vt');
  const violations = check(input);
  for (const expected of [
    'lyrel-cli reaches lyrel-runtime through normal dependencies',
    'lyrel-cli reaches lyrel-holder through normal dependencies',
    'lyrel-cli reaches lyrel-vt through normal dependencies',
    'lyrel-client reaches lyrel-vt through normal dependencies',
    'lyrel reaches lyrel-runtime through normal dependencies',
    'lyrel reaches lyrel-holder through normal dependencies',
    'lyrel reaches lyrel-vt through normal dependencies',
  ]) {
    assert.ok(violations.includes(expected), `missing violation: ${expected}\nactual: ${violations.join('\n')}`);
  }
});

test('keeps shared fixtures out of production and build dependency declarations', () => {
  const input = graph();
  const cli = input.packages.find(pkg => pkg.name === 'lyrel-cli');
  const root = input.packages.find(pkg => pkg.name === 'lyrel');
  cli.dependencies.push(dep('lyrel-test-support', 'dev'));
  assert.deepEqual(check(input), []);
  root.dependencies.push(dep('lyrel-test-support', null, 'fixtures'));
  cli.dependencies.push(dep('lyrel-test-support', 'build'));
  const violations = check(input);
  assert.deepEqual(violations.sort(), [
    'lyrel declares a non-dev dependency on lyrel-test-support',
    'lyrel-cli declares a non-dev dependency on lyrel-test-support',
  ].sort());
});

test('locks lyrel-foundation boundaries and keeps lyrel-wire strictly L0', () => {
  const input = graph();
  for (const forbiddenDep of ['lyrel-runtime', 'lyrel-protocol', 'lyrel-core', 'lyrel-server', 'lyrel-terminal', 'lyrel-client', 'gpui-kit']) {
    input.normal.get('lyrel-foundation').add(forbiddenDep);
  }
  input.packages.find(pkg => pkg.name === 'lyrel-foundation').dependencies.push(dep('gpui', 'dev'));
  input.normal.get('lyrel-wire').add('lyrel-foundation');
  const violations = check(input);
  for (const expected of [
    'lyrel-foundation declares a dependency on GPUI framework gpui',
    'lyrel-foundation reaches lyrel-runtime through normal dependencies',
    'lyrel-foundation reaches lyrel-protocol through normal dependencies',
    'lyrel-foundation reaches lyrel-core through normal dependencies',
    'lyrel-foundation reaches lyrel-server through normal dependencies',
    'lyrel-foundation reaches lyrel-terminal through normal dependencies',
    'lyrel-foundation reaches lyrel-client through normal dependencies',
    'lyrel-foundation reaches gpui-kit through normal dependencies',
    'lyrel-wire reaches lyrel-foundation through normal dependencies',
  ]) {
    assert.ok(violations.includes(expected), `missing violation: ${expected}\nactual: ${violations.join('\n')}`);
  }
});

test('forbids lyrel-runtime, lyrel-sftp, and lyrel-ui-base from depending on lyrel-protocol or lyrel-core', () => {
  const input = graph();
  input.normal.get('lyrel-runtime').add('lyrel-protocol');
  input.normal.get('lyrel-sftp').add('lyrel-protocol');
  input.normal.get('lyrel-sftp').add('lyrel-core');
  input.normal.get('lyrel-ui-base').add('lyrel-protocol');
  input.normal.get('lyrel-ui-base').add('lyrel-core');
  const violations = check(input);
  for (const expected of [
    'lyrel-runtime reaches lyrel-protocol through normal dependencies',
    'lyrel-sftp reaches lyrel-protocol through normal dependencies',
    'lyrel-sftp reaches lyrel-core through normal dependencies',
    'lyrel-ui-base reaches lyrel-protocol through normal dependencies',
    'lyrel-ui-base reaches lyrel-core through normal dependencies',
  ]) {
    assert.ok(violations.includes(expected), `missing violation: ${expected}\nactual: ${violations.join('\n')}`);
  }
});

test('forbids lyrel-host, lyrel-workbench-editor, and lyrel-insights from reaching L1 kernel or legacy crates', () => {
  const input = graph();
  for (const target of ['lyrel-host', 'lyrel-workbench-editor', 'lyrel-insights']) {
    for (const denied of ['lyrel-runtime', 'lyrel-holder', 'lyrel-vt', 'lyrel-tsp', 'lyrel-core', 'lyrel-protocol', 'lyrel-server']) {
      input.normal.get(target).add(denied);
    }
  }
  input.packages.find(pkg => pkg.name === 'lyrel-host').dependencies.push(dep('gpui', 'dev'));
  const violations = check(input);
  assert.ok(violations.includes('lyrel-host declares a dependency on GPUI framework gpui'));
  for (const target of ['lyrel-host', 'lyrel-workbench-editor', 'lyrel-insights']) {
    for (const denied of ['lyrel-runtime', 'lyrel-holder', 'lyrel-vt', 'lyrel-tsp', 'lyrel-core', 'lyrel-protocol', 'lyrel-server']) {
      const expected = `${target} reaches ${denied} through normal dependencies`;
      assert.ok(violations.includes(expected), `missing violation: ${expected}\nactual: ${violations.join('\n')}`);
    }
  }
});

test('forbids lyrel-updater from depending on lyrel-core, lyrel-protocol, or L1 kernel crates', () => {
  const input = graph();
  input.normal.get('lyrel-updater').add('lyrel-core');
  input.normal.get('lyrel-updater').add('lyrel-protocol');
  input.normal.get('lyrel-updater').add('lyrel-runtime');
  const violations = check(input);
  for (const expected of [
    'lyrel-updater reaches lyrel-core through normal dependencies',
    'lyrel-updater reaches lyrel-protocol through normal dependencies',
    'lyrel-updater reaches lyrel-runtime through normal dependencies',
  ]) {
    assert.ok(violations.includes(expected), `missing violation: ${expected}\nactual: ${violations.join('\n')}`);
  }
});

test('forbids lyrel-cli from depending on lyrel-protocol, lyrel-core, or rio-vt in prod or dev', () => {
  const input = graph();
  const cli = input.packages.find(pkg => pkg.name === 'lyrel-cli');
  cli.dependencies.push(workspaceDep('lyrel-protocol'));
  cli.dependencies.push(workspaceDep('lyrel-core', 'dev'));
  cli.dependencies.push(dep('rio-vt', 'dev'));
  input.normal.get('lyrel-cli').add('lyrel-protocol');
  input.normal.get('lyrel-cli').add('rio-vt');
  const violations = check(input);
  for (const expected of [
    'lyrel-cli declares a dependency on retired legacy crate lyrel-protocol',
    'lyrel-cli declares a dependency on retired legacy crate lyrel-core',
    'lyrel-cli declares a dependency on forbidden legacy crate rio-vt',
    'lyrel-cli reaches lyrel-protocol through normal dependencies',
    'lyrel-cli reaches rio-vt through normal dependencies',
  ]) {
    assert.ok(violations.includes(expected), `missing violation: ${expected}\nactual: ${violations.join('\n')}`);
  }
});

test('keeps lyrel-sqlite GUI-free and out of CLI and foundation graphs', () => {
  const input = graph();
  input.normal.get('lyrel-sqlite').add('lyrel-runtime');
  input.normal.get('lyrel-sqlite').add('lyrel-client');
  input.normal.get('lyrel-sqlite').add('lyrel-ui-base');
  input.normal.get('lyrel-cli').add('lyrel-sqlite');
  input.normal.get('lyrel-foundation').add('lyrel-sqlite');
  const violations = check(input);
  for (const expected of [
    'lyrel-sqlite reaches lyrel-runtime through normal dependencies',
    'lyrel-sqlite reaches lyrel-client through normal dependencies',
    'lyrel-sqlite reaches lyrel-ui-base through normal dependencies',
    'lyrel-cli reaches lyrel-sqlite through normal dependencies',
    'lyrel-foundation reaches lyrel-sqlite through normal dependencies',
  ]) {
    assert.ok(violations.includes(expected), `missing violation: ${expected}\nactual: ${violations.join('\n')}`);
  }
});

test('bans re-introducing retired legacy crates anywhere and bans client rio-vt production deps', () => {
  const input = graph();
  input.packages.push({ name: 'lyrel-server', dependencies: [], manifest_path: manifestPath('lyrel-server') });
  const root = input.packages.find(pkg => pkg.name === 'lyrel');
  root.dependencies.push(dep('rio-vt'));
  root.dependencies.push(dep('lyrel-core', 'dev'));
  input.normal.get('lyrel').add('rio-vt');
  const violations = check(input);
  for (const expected of [
    'Unexpected workspace member: lyrel-server',
    'lyrel declares a dependency on retired legacy crate lyrel-core',
    'lyrel declares a direct production dependency on rio-vt',
    'lyrel reaches rio-vt through normal dependencies',
  ]) {
    assert.ok(violations.includes(expected), `missing violation: ${expected}\nactual: ${violations.join('\n')}`);
  }
});
