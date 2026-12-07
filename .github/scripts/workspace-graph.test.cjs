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
      { name: 'lyrel-server', dependencies: [workspaceDep('lyrel-core'), workspaceDep('lyrel-insights', 'dev')] },
      { name: 'lyrel-cli', dependencies: [workspaceDep('lyrel-wire'), workspaceDep('lyrel-foundation'), workspaceDep('lyrel-client'), dep('clap')] },
      { name: 'lyrel-core', dependencies: [dep('lyrel-protocol')] },
      { name: 'lyrel-foundation', dependencies: [] },
      { name: 'lyrel-host', dependencies: [workspaceDep('lyrel-foundation'), workspaceDep('lyrel-client'), workspaceDep('lyrel-sftp')] },
      { name: 'lyrel-protocol', dependencies: [workspaceDep('lyrel-foundation')] },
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
      ['lyrel-cli', new Set(['lyrel-foundation', 'lyrel-wire', 'lyrel-client', 'lyrel-transport'])],
      ['lyrel-server', new Set(['lyrel-core', 'lyrel-protocol', 'lyrel-foundation', 'rusqlite'])],
      ['lyrel-core', new Set(['lyrel-protocol', 'lyrel-foundation', 'rusqlite'])],
      ['lyrel-protocol', new Set(['lyrel-foundation'])],
      ['lyrel-foundation', new Set()],
      ['lyrel-host', new Set(['lyrel-foundation', 'lyrel-client', 'lyrel-transport', 'lyrel-wire', 'lyrel-sftp', 'rusqlite'])],
      ['lyrel-wire', new Set()],
      ['lyrel-transport', new Set(['lyrel-wire', 'hmac'])],
      ['lyrel-client', new Set(['lyrel-transport', 'lyrel-wire', 'hmac'])],
      ['lyrel-holder', new Set(['lyrel-conpty', 'lyrel-transport', 'lyrel-wire', 'hmac', 'portable-pty'])],
      ['lyrel-runtime', new Set(['lyrel-foundation', 'lyrel-sftp', 'lyrel-transport', 'lyrel-wire', 'lyrel-vt', 'lyrel-tsp', 'lyrel-luau', 'hmac', 'rio-vt'])],
      ['lyrel-sftp', new Set(['lyrel-foundation', 'russh-sftp'])],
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
    headless: new Set(['lyrel-foundation', 'lyrel-host', 'lyrel-protocol', 'lyrel-core', 'lyrel-server', 'lyrel-cli', 'lyrel-sftp', 'lyrel-document', 'lyrel-insights', 'lyrel-test-support']),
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

test('rejects a transitive daemon dependency in the CLI and transitive insights in server', () => {
  const input = graph();
  input.normal.get('lyrel-cli').add('tokio');
  input.normal.get('lyrel-server').add('lyrel-insights');
  const violations = check(input);
  assert.ok(violations.some(line => /lyrel-cli.*tokio/.test(line)), violations);
  assert.ok(violations.some(line => /lyrel-server.*lyrel-insights/.test(line)), violations);
});

test('keeps content diff and its document decoders out of Host and CLI consumers', () => {
  const input = graph();
  for (const consumer of ['lyrel-cli', 'lyrel-server', 'lyrel-protocol']) {
    input.normal.get(consumer).add('lyrel-content-diff');
  }
  input.normal.get('lyrel-content-diff').add('gpui-kit');
  assert.deepEqual(check(input), [
    'lyrel-cli reaches lyrel-content-diff through normal dependencies',
    'lyrel-server reaches lyrel-content-diff through normal dependencies',
    'lyrel-protocol reaches lyrel-content-diff through normal dependencies',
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
  const server = input.packages.find(pkg => pkg.name === 'lyrel-server');
  server.dependencies[0].rename = 'daemon';
  assert.deepEqual(check(input), []);
});

test('a same-name external crate cannot replace either workspace production edge', () => {
  const input = graph();
  const cli = input.packages.find(pkg => pkg.name === 'lyrel-cli');
  cli.dependencies[0] = { ...workspaceDep('lyrel-wire'), path: path.resolve('elsewhere', 'lyrel-wire') };
  const server = input.packages.find(pkg => pkg.name === 'lyrel-server');
  server.dependencies[0] = { ...dep('lyrel-core'), source: 'registry+https://github.com/rust-lang/crates.io-index' };
  assert.deepEqual(check(input), [
    'lyrel-cli must depend on workspace lyrel-wire in production',
    'lyrel-cli declares a production dependency on lyrel-wire outside its workspace protocol boundary',
    'lyrel-server must depend only on workspace lyrel-core in production; found: lyrel-core',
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

test('core and protocol remain free of GPUI independently of the CLI and server feature selections', () => {
  const input = graph();
  input.normal.get('lyrel-core').add('gpui-fast');
  const protocol = input.packages.find(pkg => pkg.name === 'lyrel-protocol');
  protocol.dependencies.push({ ...dep('gpui-kit', 'dev', 'ui'), target: 'cfg(target_arch = "riscv64")' });
  assert.deepEqual(check(input), [
    'lyrel-protocol declares a dependency on GPUI framework gpui-kit',
    'lyrel-core reaches gpui-fast through normal dependencies',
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

test('keeps the server one edge deep and detects renamed direct GUI engine dependencies', () => {
  const input = graph();
  input.packages.find(pkg => pkg.name === 'lyrel-server').dependencies.push(dep('log'));
  const root = input.packages.find(pkg => pkg.name === 'lyrel');
  root.dependencies.push(dep('webview2-com', null, 'web_surface'));
  root.features.updater = [];
  const violations = check(input);
  assert.ok(violations.some(line => /lyrel-server.*log/.test(line)), violations);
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
    'lyrel-cli declares a dependency on forbidden legacy crate lyrel-protocol',
    'lyrel-cli declares a dependency on forbidden legacy crate lyrel-core',
    'lyrel-cli declares a dependency on forbidden legacy crate rio-vt',
    'lyrel-cli reaches lyrel-protocol through normal dependencies',
    'lyrel-cli reaches rio-vt through normal dependencies',
  ]) {
    assert.ok(violations.includes(expected), `missing violation: ${expected}\nactual: ${violations.join('\n')}`);
  }
});
