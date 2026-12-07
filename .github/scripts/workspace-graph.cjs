'use strict';

const { execFileSync } = require('node:child_process');
const path = require('node:path');

const editor = 'lyrel-workbench-editor';
const terminal = 'lyrel-terminal';
const contentDiff = 'lyrel-content-diff';
// `lyrel-content-diff` is GUI-free but desktop-owned: the tree-sitter
// grammars must never enter the CLI, protocol, or headless production graphs,
// and the shell is its only consumer. It is excluded from the headless build
// with the other desktop-only packages.
const desktopMembers = ['lyrel', 'lyrel-updater', 'lyrel-ui-base', 'lyrel-markdown-editor', terminal, editor, contentDiff];
const workspaceMembers = new Set([
  'lyrel-foundation', 'lyrel-host', 'lyrel-protocol', 'lyrel-core', 'lyrel-server', 'lyrel-cli',
  'lyrel-wire', 'lyrel-transport', 'lyrel-runtime', 'lyrel-holder', 'lyrel-client', 'lyrel-vt', 'lyrel-tsp', 'lyrel-luau',
  'lyrel-conpty', 'lyrel-sftp',
  'lyrel-document', 'lyrel-insights', 'lyrel-test-support', ...desktopMembers,
]);
const desktopTargets = ['x86_64-pc-windows-msvc', 'aarch64-apple-darwin'];
const headlessTargets = ['x86_64-unknown-linux-gnu', 'x86_64-unknown-linux-musl', 'aarch64-unknown-linux-musl'];
const editorEngines = ['lyrel-document', 'lyrel-markdown-editor', 'webview2-com', 'wry', 'merman'];
const guiFreeRoots = new Set(['lyrel-cli', 'lyrel-server', 'lyrel-core', 'lyrel-protocol', 'lyrel-foundation', 'lyrel-host', 'lyrel-sftp', 'lyrel-wire', 'lyrel-transport', 'lyrel-conpty', 'lyrel-runtime', 'lyrel-holder', 'lyrel-client', 'lyrel-vt', 'lyrel-tsp', 'lyrel-luau']);
const gpuiFrameworks = new Set(['gpui', 'gpui-base', 'gpui-component', 'gpui-fast', 'gpui-kit', 'gpui-pre']);
const cliAllowedDirectWorkspaceDeps = new Set(['lyrel-foundation', 'lyrel-wire', 'lyrel-client', 'lyrel-luau']);
const cliAllowedTransitiveWorkspaceDeps = new Set(['lyrel-foundation', 'lyrel-wire', 'lyrel-client', 'lyrel-transport', 'lyrel-luau']);
const l1KernelCrates = ['lyrel-runtime', 'lyrel-holder', 'lyrel-vt', 'lyrel-tsp'];
const cliForbiddenAllKinds = ['lyrel-protocol', 'lyrel-core', 'rio-vt'];
const forbidden = {
  'lyrel': [...l1KernelCrates],
  'lyrel-cli': [...l1KernelCrates, 'lyrel-protocol', 'lyrel-core', 'rio-vt', 'lyrel-conpty', 'lyrel-sftp', 'russh', 'russh-sftp', 'tokio', 'rusqlite', 'portable-pty', contentDiff],
  'lyrel-server': ['lyrel-insights', contentDiff],
  'lyrel-core': [],
  'lyrel-protocol': [contentDiff],
  'lyrel-foundation': [...l1KernelCrates, 'lyrel-protocol', 'lyrel-core', 'lyrel-server', terminal, 'lyrel-client', contentDiff, 'rio-vt'],
  'lyrel-host': [...l1KernelCrates, 'lyrel-protocol', 'lyrel-core', 'lyrel-server', terminal, contentDiff, 'rio-vt'],
  'lyrel-wire': ['lyrel-foundation', 'lyrel-transport', 'lyrel-runtime', 'lyrel-holder', 'lyrel-client', 'lyrel-core', 'lyrel-protocol', 'rio-vt', 'portable-pty', 'hmac'],
  'lyrel-transport': ['lyrel-runtime', 'lyrel-holder', 'lyrel-client', 'lyrel-core', 'lyrel-protocol', 'rio-vt', 'portable-pty'],
  'lyrel-client': [...l1KernelCrates, 'lyrel-core', 'lyrel-protocol', 'lyrel-conpty', 'rio-vt', 'portable-pty'],
  'lyrel-holder': ['lyrel-runtime', 'lyrel-client', 'lyrel-protocol', 'lyrel-core', 'rio-vt'],
  'lyrel-runtime': ['lyrel-holder', 'lyrel-client', 'lyrel-core', 'lyrel-protocol', 'portable-pty'],
  'lyrel-sftp': [...l1KernelCrates, 'lyrel-core', 'lyrel-protocol', 'lyrel-server', terminal, 'lyrel-client', contentDiff, 'rio-vt'],
  'lyrel-updater': [...l1KernelCrates, 'lyrel-core', 'lyrel-protocol', 'lyrel-server', 'rio-vt'],
  'lyrel-vt': ['lyrel-runtime', 'lyrel-holder', 'lyrel-client', 'lyrel-core', 'lyrel-transport', 'lyrel-tsp', 'portable-pty'],
  'lyrel-tsp': ['lyrel-runtime', 'lyrel-holder', 'lyrel-client', 'lyrel-core', 'lyrel-protocol', 'lyrel-transport', 'lyrel-vt', 'rio-vt', 'portable-pty'],
  'lyrel-luau': ['lyrel-runtime', 'lyrel-holder', 'lyrel-client', 'lyrel-core', 'lyrel-protocol', 'lyrel-transport', 'lyrel-vt', 'rio-vt', 'portable-pty'],
  [contentDiff]: ['gpui-kit', 'lyrel-protocol', 'lyrel-core'],
  'lyrel-ui-base': ['lyrel', 'lyrel-core', 'lyrel-protocol', terminal, editor, 'rio-vt', 'rio-graphics', ...editorEngines],
  [terminal]: ['lyrel', 'lyrel-core', 'lyrel-protocol', 'rio-vt', editor, ...editorEngines],
  // The Markdown image proxy resolver is injected by the desktop shell, so
  // the workbench links none of the installer's archive machinery.
  [editor]: [...l1KernelCrates, 'lyrel-protocol', 'lyrel-core', 'lyrel-server', 'lyrel', terminal, 'async_zip'],
  'lyrel-insights': [...l1KernelCrates, 'lyrel-protocol', 'lyrel-core', 'lyrel-server', 'lyrel', terminal, editor, 'async_zip'],
};
const shellEngines = [
  'rusqlite', 'rusty-leveldb', 'aes-gcm', ...editorEngines, 'lsp-types', 'tree-sitter',
];

function graphViolations(packages, normal, headless) {
  const byName = new Map(packages.map(pkg => [pkg.name, pkg]));
  const missing = [...workspaceMembers].filter(name => !byName.has(name));
  const unexpected = [...byName.keys()].filter(name => !workspaceMembers.has(name));
  const violations = [
    ...missing.map(name => `Missing workspace member: ${name}`),
    ...unexpected.map(name => `Unexpected workspace member: ${name}`),
  ];
  if (missing.length > 0) return violations;
  const directNormal = (name) => new Set(byName.get(name).dependencies.filter(dep => dep.kind === null).map(dep => dep.name));
  for (const { name, dependencies } of packages) {
    if (dependencies.some(dep => dep.name === 'lyrel-test-support' && dep.kind !== 'dev')) {
      violations.push(`${name} declares a non-dev dependency on lyrel-test-support`);
    }
  }
  // Check declarations independently of the selected Cargo target matrix. A
  // registry or foreign path can advertise the same name as a workspace crate.
  const isWorkspaceEdge = (dependency, name) => dependency.name === name && dependency.source === null &&
    dependency.path != null && path.relative(path.dirname(byName.get(name).manifest_path), dependency.path) === '';
  const cliAllDeps = byName.get('lyrel-cli').dependencies;
  for (const dep of cliAllDeps) {
    if (cliForbiddenAllKinds.includes(dep.name)) {
      violations.push(`lyrel-cli declares a dependency on forbidden legacy crate ${dep.name}`);
    }
  }
  const cli = cliAllDeps.filter(dep => dep.kind === null);
  if (!cli.some(dep => isWorkspaceEdge(dep, 'lyrel-wire'))) {
    violations.push('lyrel-cli must depend on workspace lyrel-wire in production');
  }
  for (const dep of cli) {
    if (forbidden['lyrel-cli'].includes(dep.name)) {
      if (!cliForbiddenAllKinds.includes(dep.name)) {
        violations.push(`lyrel-cli declares a direct production dependency on ${dep.name}`);
      }
    } else if (
      (dep.path != null || workspaceMembers.has(dep.name)) &&
      !(cliAllowedDirectWorkspaceDeps.has(dep.name) && isWorkspaceEdge(dep, dep.name))
    ) {
      violations.push(`lyrel-cli declares a production dependency on ${dep.name} outside its workspace protocol boundary`);
    }
  }
  const server = byName.get('lyrel-server').dependencies.filter(dep => dep.kind === null);
  if (server.length === 0 || !server.every(dep => isWorkspaceEdge(dep, 'lyrel-core'))) {
    violations.push(`lyrel-server must depend only on workspace lyrel-core in production; found: ${server.map(dep => dep.name).join(', ') || '(none)'}`);
  }
  for (const name of guiFreeRoots) {
    for (const dep of byName.get(name).dependencies) {
      if (gpuiFrameworks.has(dep.name) && (dep.kind === null || name === 'lyrel-core' || name === 'lyrel-protocol' || name === 'lyrel-foundation' || name === 'lyrel-host')) {
        violations.push(`${name} declares a dependency on GPUI framework ${dep.name}`);
      }
    }
  }
  const { features: shellFeatures, dependencies: shellDependencies } = byName.get('lyrel');
  const nativeHarness = 'native-markdown-tests';
  for (const dependency of shellDependencies) {
    const { name, kind, rename, optional } = dependency;
    if (kind !== null || !shellEngines.includes(name)) continue;
    // Side Panel previews are owned by the desktop shell. Keep their native
    // engines platform-scoped and the draw.io document bridge in the editor.
    if (!rename && name === 'webview2-com' && dependency.target === 'cfg(windows)') continue;
    // The main-thread Markdown consumer compiles in the shell library to
    // exercise real window composition, but only in the opt-in test build.
    const testOnly = name === 'lyrel-markdown-editor' && optional && !rename &&
      shellFeatures[nativeHarness]?.includes(`dep:${name}`) &&
      !Object.entries(shellFeatures).some(([feature, enables]) => feature !== nativeHarness &&
        enables.some(entry => entry === nativeHarness || entry === `dep:${name}` ||
          entry === name || entry.startsWith(`${name}/`)));
    if (!testOnly) violations.push(`lyrel declares a direct production dependency on ${name}`);
  }
  if (Object.hasOwn(byName.get('lyrel').features, 'updater')) violations.push('lyrel declares the removed updater feature');
  // The pinned GPUI Kit depends on LSP value types. Only the workbench may
  // declare that dependency itself; it owns the actual LSP client.
  for (const name of ['lyrel-ui-base', terminal]) {
    if (directNormal(name).has('lsp-types')) violations.push(`${name} declares a direct production dependency on lsp-types`);
  }
  for (const [from, to] of [[terminal, editor], [editor, terminal]]) {
    if (byName.get(from).dependencies.some(dep => dep.name === to)) violations.push(`${from} declares a direct dependency on ${to}`);
  }
  // The workbench editor gets its Markdown image proxy resolver injected by
  // the desktop shell; enabling lyrel-host's installer feature would compile
  // the downloader back into the editor's dependency graph.
  for (const dependency of byName.get(editor).dependencies) {
    if ((dependency.name === 'lyrel-host' || dependency.name === 'lyrel-core') && dependency.features?.includes('remote-install')) {
      violations.push(`${editor} must not enable the remote-install feature on ${dependency.name}`);
    }
  }
  for (const [name, denied] of Object.entries(forbidden)) {
    const dependencies = normal.get(name);
    if (!dependencies) throw Error(`Missing resolved production graph: ${name}`);
    for (const dependency of dependencies) {
      const violatesCliBoundary = name === 'lyrel-cli' && workspaceMembers.has(dependency) && !cliAllowedTransitiveWorkspaceDeps.has(dependency);
      if (denied.includes(dependency) || violatesCliBoundary || (guiFreeRoots.has(name) && gpuiFrameworks.has(dependency))) {
        violations.push(`${name} reaches ${dependency} through normal dependencies`);
      }
    }
  }
  for (const name of desktopMembers) {
    if (headless.has(name)) violations.push(`Linux headless production graph reaches ${name}`);
  }
  return violations;
}

function main() {
  const cargo = (...args) => execFileSync('cargo', args, {
    cwd: path.resolve(__dirname, '../..'),
    encoding: 'utf8',
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  const { packages } = JSON.parse(cargo('metadata', '--locked', '--format-version', '1', '--no-deps'));
  const normalNames = (targets, ...selection) => {
    const tree = cargo('tree', '--locked', '--all-features', ...targets.flatMap(target => ['--target', target]),
      ...selection, '--edges', 'normal', '--prefix', 'none', '--format', '{p}', '--color', 'never');
    return new Set(tree.trim().split(/\r?\n/).map(line => line.split(' ', 1)[0]));
  };
  // metadata keeps dev/build edges and target-qualified declarations for the
  // direct checks. cargo tree selects a package's resolved normal edges, so a
  // dev-only fixture doesn't masquerade as part of a shipped binary.
  const normal = new Map(Object.keys(forbidden).map((name) => {
    const targets = guiFreeRoots.has(name) ? [...desktopTargets, ...headlessTargets] : desktopTargets;
    const names = normalNames(targets, '-p', name);
    if (!names.delete(name)) throw Error(`Cargo did not resolve the package ${name}`);
    return [name, names];
  }));
  // --exclude removes workspace roots, not dependencies reached from them.
  const headless = normalNames(headlessTargets, '--workspace', ...desktopMembers.flatMap(name => ['--exclude', name]));
  const violations = graphViolations(packages, normal, headless);
  if (violations.length) {
    console.error(violations.join('\n'));
    process.exitCode = 1;
    return;
  }
  console.log('Workspace production dependency constraints pass');
}

if (require.main === module) main();
module.exports = { graphViolations };
