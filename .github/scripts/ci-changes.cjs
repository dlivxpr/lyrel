'use strict';

const { execFileSync } = require('node:child_process');
const { createHash } = require('node:crypto');
const { appendFileSync, readFileSync } = require('node:fs');
const path = require('node:path');

const FULL = { desktop: true, linux: true, server: true, release: true };
const NONE = { desktop: false, linux: false, server: false, release: false };
const SHA = /^[0-9a-f]{40}$/;
const REPOSITORY = /^[\w.-]+\/[\w.-]+$/;
// 显式要求完整门禁的标签：Draft PR 打上它之后同样跑三平台矩阵。
const FULL_GATE_LABEL = 'ci:full';
const CARGO_INPUT = /(^|\/)Cargo\.(toml|lock)$|^\.cargo\//;
const releaseOnly = new Set([
  '.github/workflows/release.yml',
  '.github/workflows/release-build.yml',
  '.github/scripts/assemble-release.sh',
  '.github/scripts/bundle-macos.sh',
  '.github/scripts/bundle-windows.ps1',
  '.github/scripts/verify-windows-install.ps1',
  '.github/scripts/verify-windows-package.ps1',
  '.github/scripts/windows-installer.iss',
  '.github/scripts/generate-checksums.sh',
]);
const sharedReleaseInputs = new Set([
  '.github/scripts/assert-static.sh',
  '.github/scripts/assert-macho.sh',
  '.github/scripts/assert-no-vcruntime.ps1',
  '.github/scripts/select-macos-sdk.sh',
  '.github/scripts/runtime-artifact.cjs',
  '.github/scripts/ci-runtime-reuse.cjs',
]);
const WORKSPACE_GRAPH_SCRIPT = '.github/scripts/workspace-graph.cjs';
const REPO_ROOT = path.resolve(__dirname, '../..');

const PREFLIGHT_ONLY_FILES = [
  '.github/workflows/docs.yml',
  '.github/scripts/ci-changes.cjs',
  '.github/scripts/ci-main-reuse.cjs',
  '.github/scripts/host-boundary.cjs',
  '.github/scripts/check-host-boundary.sh',
  '.github/dependabot.yml',
  '.gitattributes',
  '.gitignore',
];
const PREFLIGHT_ONLY_SET = new Set(PREFLIGHT_ONLY_FILES);

const DESKTOP_ONLY_PREFIXES = [
  'src/',
  'crates/lyrel-markdown-editor/',
  'crates/lyrel-updater/',
  'crates/lyrel-ui-base/',
  'crates/lyrel-terminal/',
  'crates/lyrel-workbench-editor/',
  'crates/lyrel-content-diff/',
  'tests/',
  'assets/icons/',
  'assets/drawio/',
];
const DESKTOP_ONLY_FILES = ['build.rs'];

const DESKTOP_AND_LINUX_ONLY_PREFIXES = [
  'crates/lyrel-cli/',
  'crates/lyrel-document/',
  'crates/lyrel-insights/',
  'crates/lyrel-test-support/',
];

const WINDOWS_ONLY_PREFIXES = [
  'crates/lyrel-conpty/',
];
const WINDOWS_ONLY_FILES = [
  'src/ui/browser/surface/windows_host.rs',
];
const WINDOWS_ONLY_PATTERNS = [
  /^scripts\/[^/]*windows[^/]*\.ps1$/,
  /^scripts\/[^/]*conpty[^/]*\.ps1$/,
];

const MACOS_ONLY_PATTERNS = [
  /^crates\/lyrel-updater\/src\/macos[^/]*\.rs$/,
  /^\.github\/scripts\/[^/]*macos[^/]*\.sh$/,
];

const NATIVE_MD_PATHS = [
  'src/ui/block_view.rs',
  'src/ui/block_diff.rs',
  'src/ui/app.rs',
  'tests/native_markdown.rs',
  'tests/native_markdown/',
  'crates/lyrel-markdown-editor/',
  'crates/lyrel-workbench-editor/',
  'crates/lyrel-document/',
  'crates/lyrel-ui-base/',
];
const NATIVE_TERM_PATHS = [
  'src/ui/terminal_view.rs',
  'src/ui/terminal_view/',
  'src/ui/block_view.rs',
  'src/ui/app.rs',
  'src/terminal_tests/',
  'tests/native_terminal.rs',
  'tests/native_terminal/',
  'crates/lyrel-vt/',
  'crates/lyrel-tsp/',
  'crates/lyrel-terminal/',
  'crates/lyrel-ui-base/',
];

const SERVER_INPUT_PREFIXES = [
  'crates/lyrel-runtime/src/',
  'crates/lyrel-holder/src/',
];
const SERVER_INPUT_FILES = [
  '.github/scripts/assert-static.sh',
  '.github/scripts/assert-macho.sh',
  '.github/scripts/build-macos-runtime.sh',
];

const RUNTIME_SUBPROCESS_DEPS = {
  'lyrel-holder': ['lyrel-runtime'],
  'lyrel-runtime': ['lyrel-host', 'lyrel-cli', 'lyrel', 'lyrel-updater'],
  'lyrel-client': ['lyrel-runtime'],
  'lyrel-test-support': ['lyrel'],
};

const CLASSIFIER_STATIC_PATHS = [
  ...releaseOnly,
  ...sharedReleaseInputs,
  ...PREFLIGHT_ONLY_FILES,
  ...DESKTOP_ONLY_PREFIXES,
  ...DESKTOP_ONLY_FILES,
  ...DESKTOP_AND_LINUX_ONLY_PREFIXES,
  ...WINDOWS_ONLY_PREFIXES,
  ...WINDOWS_ONLY_FILES,
  ...NATIVE_MD_PATHS,
  ...NATIVE_TERM_PATHS,
  ...SERVER_INPUT_PREFIXES,
  ...SERVER_INPUT_FILES,
  WORKSPACE_GRAPH_SCRIPT,
];

function git(...args) {
  return execFileSync('git', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
}

function readEvent(env) {
  try {
    return JSON.parse(readFileSync(env.GITHUB_EVENT_PATH, 'utf8'));
  } catch {
    // 事件体是门禁输入之一：读不到就走保守路径，由 gate() 退回完整矩阵。
    return undefined;
  }
}

function checkoutSha(env) {
  const after = env.GITHUB_SHA;
  if (!SHA.test(after) || git('rev-parse', 'HEAD').trim() !== after) {
    throw new Error('checkout does not match the event SHA');
  }
  return after;
}

function changedFiles(env, event, after = checkoutSha(env)) {
  let before;
  if (env.GITHUB_EVENT_NAME === 'push') {
    before = event.before;
    if (event.forced || event.after !== after || !SHA.test(before) || /^0+$/.test(before)) {
      throw new Error('push range is incomplete or rewritten');
    }
    git('merge-base', '--is-ancestor', before, after);
  } else if (env.GITHUB_EVENT_NAME === 'pull_request') {
    const { base, head } = event.pull_request ?? {};
    before = base?.sha;
    if (!SHA.test(before) || !SHA.test(head?.sha)) throw new Error('PR range is incomplete');
    const parents = git('show', '-s', '--format=%P', after).trim().split(' ');
    if (parents.length !== 2 || parents[1] !== head.sha) {
      throw new Error('checkout is not the expected PR merge commit');
    }
    if (parents[0] !== before) {
      // GitHub can regenerate the merge ref after the event's target branch advances.
      if (!base.ref) throw new Error('PR base branch is missing');
      const target = git('show-ref', '--verify', '--hash', `refs/remotes/origin/${base.ref}`).trim();
      git('merge-base', '--is-ancestor', before, parents[0]);
      git('merge-base', '--is-ancestor', parents[0], target);
      before = parents[0];
    }
  } else if (env.GITHUB_EVENT_NAME === 'merge_group') {
    const { base_sha, head_sha } = event?.merge_group ?? {};
    before = base_sha;
    if (!SHA.test(before) || !SHA.test(head_sha) || head_sha !== after) {
      throw new Error('merge_group range is incomplete');
    }
    git('merge-base', '--is-ancestor', before, after);
  } else if (env.GITHUB_EVENT_NAME === 'workflow_dispatch') {
    before = git('merge-base', '--all', 'refs/remotes/origin/main', after).trim();
    if (!SHA.test(before)) throw new Error('dispatch needs a unique main merge-base');
  } else {
    throw new Error('unknown event requires full validation');
  }
  // NUL separators preserve unusual filenames; disabling renames includes both paths.
  return git('diff', '--name-only', '--no-renames', '-z', before, after, '--').split('\0').filter(Boolean);
}

function isMainPush(env) {
  return env.GITHUB_EVENT_NAME === 'push' && env.GITHUB_REF === 'refs/heads/main';
}

function committedFile(sha, file) {
  // Latin-1 round-trips the Git blob bytes, including CRLF and non-ASCII text.
  return execFileSync('git', ['cat-file', 'blob', `${sha}:${file}`], {
    encoding: 'latin1', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 4 * 1024 * 1024,
  });
}

function canonicalTable(manifest, header) {
  // Only accept the repository's plain TOML table syntax. A multiline string
  // can contain text indistinguishable from a table or field to a line scanner.
  if (/"""|'''/.test(manifest)) return undefined;
  const sections = manifest.split(/(?=^[ \t]*\[)/m);
  const matches = sections.map((section, index) => section.split('\n', 1)[0].trim() === header ? index : -1)
    .filter(index => index !== -1);
  if (matches.length === 1) return { sections, index: matches[0] };
}

const WORKSPACE_VERSION = /^version = "((?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*))"(\r?)$/m;

function inheritedMembers(after, version) {
  // --no-deps lets Cargo parse and identify workspace members on a cold runner
  // without downloading the graph. The Windows production build still resolves
  // the complete lockfile with --locked.
  const metadata = JSON.parse(execFileSync('cargo', ['metadata', '--format-version', '1', '--locked', '--offline', '--no-deps'], {
    encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 4 * 1024 * 1024, timeout: 30_000,
  }));
  const packages = new Map(metadata.packages.map(pkg => [pkg.id, pkg]));
  const names = new Set();
  for (const id of metadata.workspace_members) {
    const pkg = packages.get(id);
    const file = path.relative(process.cwd(), pkg.manifest_path).split(path.sep).join('/');
    if (pkg.source !== null || path.isAbsolute(file) || file === '..' || file.startsWith('../')) {
      throw new Error('workspace member manifest is outside the checked-out tree');
    }
    const table = canonicalTable(committedFile(after, file), '[package]');
    if (!table) throw new Error(`ambiguous workspace package table: ${file}`);
    const packageTable = table.sections[table.index];
    if (!/^version\.workspace = true\r?$/m.test(packageTable)) {
      if (pkg.version === version && !WORKSPACE_VERSION.test(packageTable)) {
        throw new Error(`ambiguous workspace version syntax: ${file}`);
      }
      continue;
    }
    if (pkg.version !== version || names.has(pkg.name)) throw new Error(`ambiguous inherited version: ${file}`);
    names.add(pkg.name);
  }
  return names;
}

function previousWorkspaceLock(lock, members, current, previous) {
  if (/"""|'''/.test(lock)) return undefined;
  const seen = new Set();
  const sections = lock.split(/(?=^\[\[package\]\]\r?$)/m);
  for (let index = 1; index < sections.length; index++) {
    const lines = sections[index].split('\n');
    const name = /^name = "([\w-]+)"\r?$/.exec(lines[1])?.[1];
    if (!members.has(name) || lines.some(line => /^[ \t]*source[ \t]*=/.test(line))) continue;
    if (seen.has(name) || WORKSPACE_VERSION.exec(lines[2] ?? '')?.[1] !== current) return undefined;
    lines[2] = lines[2].replace(`"${current}"`, `"${previous}"`);
    sections[index] = lines.join('\n');
    seen.add(name);
  }
  if (seen.size === members.size) return sections.join('');
}

function versionParent(event, files) {
  const { before, after } = event;
  // #408 limits reuse to Cargo's version fields. Combined changelog/release
  // notes commits (like c69a9646) use the ordinary manifest gate.
  if (files.length !== 2 || !files.includes('Cargo.toml') || !files.includes('Cargo.lock')) return '';
  try {
    if (event.ref !== 'refs/heads/main' ||
        git('show', '-s', '--format=%P', after).trim() !== before) return '';
    const changes = git('diff', '--raw', '--no-renames', '-z', before, after, '--').split('\0');
    if (changes.length !== 5 || ![changes[0], changes[2]].every(change =>
      /^:100644 100644 [0-9a-f]+ [0-9a-f]+ M$/.test(change))) return '';

    const parentManifest = committedFile(before, 'Cargo.toml');
    const oldTable = canonicalTable(parentManifest, '[workspace.package]');
    const newTable = canonicalTable(committedFile(after, 'Cargo.toml'), '[workspace.package]');
    if (!oldTable || !newTable) return '';
    const previous = WORKSPACE_VERSION.exec(oldTable.sections[oldTable.index])?.[1];
    const current = WORKSPACE_VERSION.exec(newTable.sections[newTable.index])?.[1];
    if (!previous || !current || previous === current) return '';
    newTable.sections[newTable.index] = newTable.sections[newTable.index].replace(WORKSPACE_VERSION,
      (_, _version, ending) => `version = "${previous}"${ending}`);
    if (newTable.sections.join('') !== parentManifest) return '';

    git('diff', '--quiet', after, '--');
    const members = inheritedMembers(after, current);
    if (!members.size) return '';
    const lock = previousWorkspaceLock(committedFile(after, 'Cargo.lock'), members, current, previous);
    return lock === committedFile(before, 'Cargo.lock') ? before : '';
  } catch (error) {
    console.error(`Version evidence unavailable; using the normal manifest gate: ${error.message}`);
    return '';
  }
}

function heavyKey(branch, sha) {
  // Actions 的组名不区分大小写，Git 分支名区分。
  return `${sha}-${createHash('sha256').update(branch).digest('hex')}`;
}

function prHeavyKey(env, request) {
  const head = request?.head;
  const base = request?.base;
  const repository = env.GITHUB_REPOSITORY?.toLowerCase();
  // 只让同仓、同分支且 base=main 的 PR 参与共享组，避免不同 base PR 争抢。
  return repository && head?.repo?.full_name?.toLowerCase() === repository &&
    base?.repo?.full_name?.toLowerCase() === repository && base.ref === 'main' &&
    typeof head.ref === 'string' && head.ref && SHA.test(head.sha)
    ? heavyKey(head.ref, head.sha) : '';
}

function dispatchIdentity(env, event) {
  const branch = env.GITHUB_REF?.match(/^refs\/heads\/(.+)$/)?.[1];
  const repository = env.GITHUB_REPOSITORY;
  if (!branch || (event?.ref !== branch && event?.ref !== env.GITHUB_REF) ||
      typeof repository !== 'string' || !REPOSITORY.test(repository) ||
      event?.repository?.full_name?.toLowerCase() !== repository.toLowerCase()) {
    throw new Error('dispatch branch or repository identity is incomplete');
  }
  return { branch, repository };
}

async function hasOpenPullRequest(env, { branch, repository }, sha) {
  if (!env.GITHUB_TOKEN || !env.GITHUB_API_URL) throw new Error('dispatch API context is incomplete');
  const url = new URL(`repos/${repository}/pulls`, `${env.GITHUB_API_URL.replace(/\/$/, '')}/`);
  url.search = new URLSearchParams({ state: 'open', head: `${repository.split('/')[0]}:${branch}`, per_page: '100' });
  const response = await fetch(url, {
    headers: { accept: 'application/vnd.github+json', authorization: `Bearer ${env.GITHUB_TOKEN}` },
    redirect: 'error', signal: AbortSignal.timeout(10_000),
  });
  if (!response.ok) throw new Error(`open PR lookup returned HTTP ${response.status}`);
  const requests = await response.json();
  if (!Array.isArray(requests)) throw new Error('open PR lookup did not return an array');
  let defer = false;
  for (const request of requests) {
    const { state, head, base } = request ?? {};
    if (!['open', 'closed'].includes(state) || typeof head?.ref !== 'string' || !SHA.test(head?.sha) ||
        !REPOSITORY.test(head?.repo?.full_name) || !REPOSITORY.test(base?.repo?.full_name)) {
      throw new Error('open PR lookup returned incomplete identity');
    }
    if (state === 'open' && head.ref === branch && head.sha === sha &&
        head.repo.full_name.toLowerCase() === repository.toLowerCase() &&
        base.repo.full_name.toLowerCase() === repository.toLowerCase()) defer = true;
  }
  if (!defer && response.headers.get('link')?.includes('rel="next"')) {
    throw new Error('open PR lookup did not cover every candidate');
  }
  return defer;
}

// 不进入编译或打包的输入：内部文档、Astro 文档站（website/）及其部署 workflow、
// 仓库代理说明、issue 模板、发行说明式 crates/*/LICENSE.md、自动化脚本自身的单测
// 与分类器。任何不在此列的未知路径都落到下面的保守分支，绝不因为「看起来像文档」
// 而跳过编译。
function isPreflightOnly(file) {
  return (
    /^docs\/.*\.(mdx?|json|css|html|svg|ico)$/.test(file) ||
    /^website\//.test(file) ||
    /^scripts\/bench\/[^/]+\.md$/.test(file) ||
    /^[^/]+\.md$/.test(file) ||
    /^\.agent\/skills\/[^/]+\/.+\.md$/.test(file) ||
    /^\.github\/ISSUE_TEMPLATE\//.test(file) ||
    /^crates\/[^/]+\/[A-Z_]+\.md$/.test(file) ||
    /^\.github\/scripts\/[^/]+\.test\.cjs$/.test(file) ||
    PREFLIGHT_ONLY_SET.has(file)
  );
}

function isWindowsOnly(file) {
  if (CARGO_INPUT.test(file)) return false;
  return (
    WINDOWS_ONLY_PREFIXES.some(prefix => file.startsWith(prefix)) ||
    WINDOWS_ONLY_FILES.includes(file) ||
    WINDOWS_ONLY_PATTERNS.some(re => re.test(file))
  );
}

function isMacosOnly(file) {
  if (CARGO_INPUT.test(file)) return false;
  return MACOS_ONLY_PATTERNS.some(re => re.test(file));
}

function detectPlatformOnly(files) {
  const relevant = files.filter(file => !isPreflightOnly(file) && !releaseOnly.has(file));
  if (relevant.length === 0) return null;
  if (relevant.every(isWindowsOnly)) return 'windows';
  if (relevant.every(isMacosOnly)) return 'macos';
  return null;
}

// 只在桌面（GUI/updater/native harness）与 Apple/Windows 目标上编译的输入；
// Linux headless 显式排除桌面包；manifest 变化仍按共享解析输入处理。
function isDesktopOnly(file) {
  return (
    DESKTOP_ONLY_FILES.includes(file) ||
    DESKTOP_ONLY_PREFIXES.some(prefix => file.startsWith(prefix)) ||
    isWindowsOnly(file) ||
    isMacosOnly(file)
  );
}

// GUI-free 也进 Linux headless 图的成员：CLI、lyrel-document 的全部文档引擎、
// lyrel-insights 的 skills/statistics/github/usage 模型（浏览器读取器仍只进
// 桌面目标）、共享测试夹具以及集成测试。lyrel-runtime / lyrel-holder / lyrel-foundation
// 同是 server 生产依赖，源码不在此列：保守分支同时触发 server。
function isDesktopAndLinuxOnly(file) {
  return (
    DESKTOP_AND_LINUX_ONLY_PREFIXES.some(prefix => file.startsWith(prefix)) ||
    /^crates\/lyrel-(runtime|holder|foundation|host)\/tests\//.test(file)
  );
}

function isServerInput(file) {
  return CARGO_INPUT.test(file) ||
    SERVER_INPUT_PREFIXES.some(prefix => file.startsWith(prefix)) ||
    SERVER_INPUT_FILES.includes(file);
}

// Dynamic workspace reverse-dependency closure (sound over Rust's crate DAG
// plus explicit cross-process binary runtime edges).
// Any file outside a single crate's `src/` or `tests/` falls back to full
// `--workspace` so manifest/shared-input changes never skip downstream tests.
let cachedReverseDeps;

function buildReverseDeps(cwd = REPO_ROOT) {
  if (cwd === REPO_ROOT && cachedReverseDeps) return cachedReverseDeps;
  const metadata = JSON.parse(execFileSync(
    'cargo',
    ['metadata', '--format-version', '1', '--locked', '--offline', '--no-deps'],
    { cwd, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 8 * 1024 * 1024, timeout: 30_000 },
  ));
  const members = new Set(metadata.workspace_members);
  const memberPackages = metadata.packages.filter(pkg => members.has(pkg.id));
  const names = new Set(memberPackages.map(pkg => pkg.name));
  const direct = new Map([...names].map(name => [name, new Set()]));
  for (const pkg of memberPackages) {
    for (const dep of pkg.dependencies) {
      if (names.has(dep.name)) direct.get(dep.name).add(pkg.name);
    }
  }
  for (const [dep, consumers] of Object.entries(RUNTIME_SUBPROCESS_DEPS)) {
    if (!direct.has(dep)) throw new Error(`unknown runtime subprocess dependency source: ${dep}`);
    for (const consumer of consumers) {
      if (!names.has(consumer)) throw new Error(`unknown runtime subprocess dependency target: ${consumer}`);
      direct.get(dep).add(consumer);
    }
  }
  const closure = {};
  for (const root of [...names].sort()) {
    const visited = new Set([root]);
    const queue = [root];
    while (queue.length > 0) {
      const current = queue.shift();
      for (const next of [...direct.get(current)].sort()) {
        if (!visited.has(next)) {
          visited.add(next);
          queue.push(next);
        }
      }
    }
    closure[root] = [...visited];
  }
  if (cwd === REPO_ROOT) cachedReverseDeps = closure;
  return closure;
}

const HEADLESS_CRATES = new Set([
  'lyrel-foundation', 'lyrel-host', 'lyrel-sqlite', 'lyrel-wire', 'lyrel-transport', 'lyrel-client',
  'lyrel-runtime', 'lyrel-holder', 'lyrel-vt', 'lyrel-tsp', 'lyrel-luau', 'lyrel-sftp',
  'lyrel-cli', 'lyrel-document', 'lyrel-insights', 'lyrel-test-support', 'lyrel-conpty',
]);
const FULL_LINUX_EXCLUDE =
  '--workspace --exclude lyrel --exclude lyrel-terminal --exclude lyrel-markdown-editor ' +
  '--exclude lyrel-ui-base --exclude lyrel-updater --exclude lyrel-workbench-editor --exclude lyrel-content-diff';
const LINUX_CRATE_FEATURES = [
  ['lyrel-host', 'lyrel-host/remote-install'],
  ['lyrel-document', 'lyrel-document/formats'],
  ['lyrel-document', 'lyrel-document/test-fixtures'],
  ['lyrel-insights', 'lyrel-insights/test-support'],
];
const FULL_LINUX_FEATURES = LINUX_CRATE_FEATURES.map(([, feat]) => feat).join(',');

function matchesPathSpec(file, spec) {
  return spec.endsWith('/') ? file.startsWith(spec) : file === spec;
}

function crateForFile(file, reverseDeps) {
  if (file.startsWith('src/') || file.startsWith('tests/') ||
      file.startsWith('assets/icons/') || file.startsWith('assets/drawio/')) {
    return 'lyrel';
  }
  const m = /^crates\/([\w-]+)\/(?:src|tests)\//.exec(file);
  if (m && Object.hasOwn(reverseDeps, m[1])) return m[1];
  return null;
}

function selectPackages(files, { allowNarrow, reverseDeps } = {}) {
  const full = {
    desktop_packages: '--workspace',
    desktop_features: 'native-markdown-tests,test-support',
    linux_packages: FULL_LINUX_EXCLUDE,
    linux_features: FULL_LINUX_FEATURES,
    run_native_md: true,
    run_native_term: true,
    run_cli_e2e: true,
  };
  if (!allowNarrow || !Array.isArray(files) || files.length === 0) return full;
  const graph = reverseDeps ?? buildReverseDeps();
  const affected = new Set();
  for (const file of files) {
    if (isPreflightOnly(file) || releaseOnly.has(file)) continue;
    const crate = crateForFile(file, graph);
    if (!crate) return full;
    for (const dep of graph[crate]) affected.add(dep);
  }
  if (affected.size === 0) return full;
  const desktopList = [...affected];
  const linuxList = desktopList.filter(name => HEADLESS_CRATES.has(name));
  const hasLyrel = affected.has('lyrel');
  // Keep the exact same feature unification as `--workspace --features native-markdown-tests,test-support`
  // when `lyrel` is selected so Swatinem/rust-cache hits 100% of compiled dependencies.
  const desktop_features = hasLyrel
    ? 'lyrel/native-markdown-tests,lyrel/test-support'
    : '';
  const linuxSet = new Set(linuxList);
  const linux_features = linuxList.length
    ? LINUX_CRATE_FEATURES.filter(([crate]) => linuxSet.has(crate)).map(([, feat]) => feat).join(',')
    : FULL_LINUX_FEATURES;
  return {
    desktop_packages: desktopList.map(name => `-p ${name}`).join(' '),
    desktop_features,
    linux_packages: linuxList.length ? linuxList.map(name => `-p ${name}`).join(' ') : FULL_LINUX_EXCLUDE,
    linux_features,
    run_native_md: hasLyrel && files.some(f => NATIVE_MD_PATHS.some(spec => matchesPathSpec(f, spec))),
    run_native_term: hasLyrel && files.some(f => NATIVE_TERM_PATHS.some(spec => matchesPathSpec(f, spec))),
    run_cli_e2e: affected.has('lyrel-cli') || affected.has('lyrel-runtime') || affected.has('lyrel-holder'),
  };
}

function classify(files) {
  const scopes = { ...NONE };
  if (files.length === 0) return { ...FULL };
  for (const file of files) {
    // LICENSE and arbitrary Markdown are build inputs, not documentation by suffix.
    if (isPreflightOnly(file)) continue;
    if (CARGO_INPUT.test(file)) {
      scopes.desktop = scopes.linux = scopes.server = true;
    } else if (releaseOnly.has(file)) {
      scopes.release = true;
    } else if (isDesktopOnly(file)) {
      scopes.desktop = true;
      if (isServerInput(file)) scopes.server = true;
      if (sharedReleaseInputs.has(file)) scopes.release = true;
    } else if (isDesktopAndLinuxOnly(file)) {
      scopes.desktop = scopes.linux = true;
    } else {
      scopes.desktop = scopes.linux = scopes.server = true;
      if (sharedReleaseInputs.has(file)) scopes.release = true;
    }
  }
  return scopes;
}

// 事件层门禁：这次运行要不要三平台完整矩阵、要不要打包发行产物。
// 缺字段一律按完整门禁处理；只有能证明是 Draft（且没有 ci:full 标签）才降级。
function gate(env, event) {
  if (env.GITHUB_EVENT_NAME === 'workflow_dispatch') {
    // 已知 ci 请求仅验证代码，full 还需要生产构建和发行打包。
    const { scope: input = 'ci' } = event?.inputs ?? {};
    const valid = event && typeof event === 'object' && !Array.isArray(event) &&
      (event.inputs == null || (typeof event.inputs === 'object' && !Array.isArray(event.inputs))) &&
      (input === 'ci' || input === 'full');
    const production = !valid || input === 'full';
    return { tier: 'full', packaging: production, production, invalid: !valid };
  }
  if (env.GITHUB_EVENT_NAME === 'merge_group') {
    return { tier: 'full', packaging: false, production: false };
  }
  if (env.GITHUB_EVENT_NAME === 'pull_request') {
    if (event?.action === 'labeled') {
      if (typeof event.label?.name !== 'string' || !event.label.name) return { tier: 'full', production: false, invalid: true };
      // 无关标签不改变代码，只留 preflight 作为状态信号。
      if (event.label.name !== FULL_GATE_LABEL) return { tier: 'fast', skip: true, production: false };
    }
    const request = event?.pull_request ?? {};
    const labelsKnown = Array.isArray(request.labels) && request.labels.every(label => typeof label?.name === 'string');
    const fast = request.draft === true && labelsKnown && !request.labels.some(label => label.name === FULL_GATE_LABEL);
    return { tier: fast ? 'fast' : 'full', production: false };
  }
  return { tier: 'full', production: true };
}

function matrixFor(scopes, tier, platformOnly = null) {
  const include = [];
  if (platformOnly === 'windows') {
    if (scopes.desktop) include.push({ runner: 'windows-latest', target: 'x86_64-pc-windows-msvc' });
    return { include };
  }
  if (platformOnly === 'macos') {
    if (scopes.desktop && tier === 'full') include.push({ runner: 'macos-15', target: 'aarch64-apple-darwin' });
    return { include };
  }
  // Draft 的快速层只要 Windows + Linux；macOS 槽位留给完整门禁与 main。
  if (scopes.desktop && tier === 'full') include.push({ runner: 'macos-15', target: 'aarch64-apple-darwin' });
  if (scopes.desktop) include.push({ runner: 'windows-latest', target: 'x86_64-pc-windows-msvc' });
  if (scopes.linux) include.push({ runner: 'ubuntu-24.04', target: 'x86_64-unknown-linux-gnu' });
  return { include };
}

async function classifyEvent(env) {
  const event = readEvent(env);
  const decision = gate(env, event);
  const dispatch = env.GITHUB_EVENT_NAME === 'workflow_dispatch';
  const pr = env.GITHUB_EVENT_NAME === 'pull_request';
  const mergeGroup = env.GITHUB_EVENT_NAME === 'merge_group';
  const mainPush = isMainPush(env);
  let { tier, production } = decision;
  let defer = false;
  let heavy_key = '';
  let version_parent = '';
  let scopes;
  let files = [];
  let conservative = false;
  try {
    if (dispatch) {
      const after = checkoutSha(env);
      const identity = dispatchIdentity(env, event);
      // Queue full fallback jobs with the PR even if the lookup or diff fails.
      heavy_key = heavyKey(identity.branch, after);
      if (decision.invalid) throw new Error('event contains an unknown scope');
      defer = await hasOpenPullRequest(env, identity, after);
      if (defer) {
        scopes = { ...NONE };
        production = false;
        console.error('Deferring heavy validation to the open pull request on this branch head. ' +
          `Mark the PR Ready for review or add ${FULL_GATE_LABEL} to run the full tier. ` +
          'Retry failed PR CI jobs with node scripts/rerun-failed-ci.cjs <run-id>.');
      } else if (decision.packaging) {
        scopes = { ...FULL };
        conservative = true;
      } else {
        files = changedFiles(env, event, after);
        scopes = classify(files);
        if (!scopes.server) tier = 'fast';
      }
    } else {
      if (decision.invalid) throw new Error('event contains an unknown label');
      files = changedFiles(env, event);
      scopes = decision.skip ? { ...NONE } : classify(files);
      if (mainPush) version_parent = versionParent(event, files);
      if ((pr || mergeGroup) && !decision.skip) {
        // PR 与 merge_group 的常规桌面和 Linux 测试覆盖 core/protocol；额外静态构建仅验证特定输入。
        if (files.length > 0) scopes.server = files.some(isServerInput);
        if (pr) heavy_key = prHeavyKey(env, event.pull_request);
      }
    }
  } catch (error) {
    console.error(`Conservative full validation: ${error.message}`);
    scopes = { ...FULL };
    tier = 'full';
    conservative = true;
  }
  if (mainPush) scopes.server = true;
  // 快速层与手动 ci scope 都不产生需要上传的发行产物。
  if (tier !== 'full') scopes = { ...scopes, server: false, release: false };
  if (decision.packaging === false) scopes = { ...scopes, release: false };
  const hasFullLabel = pr && Array.isArray(event?.pull_request?.labels) &&
    event.pull_request.labels.some(label => label?.name === FULL_GATE_LABEL);
  const pkgSelection = selectPackages(files, {
    allowNarrow: (pr || mergeGroup) && !decision.skip && !hasFullLabel && !conservative,
  });
  const platformOnly = !conservative && !decision.skip ? detectPlatformOnly(files) : null;
  const workflow_changed = conservative || mainPush || files.length === 0 ||
    files.some(file => file.startsWith('.github/workflows/'));
  const manifest_changed = conservative || mainPush || files.length === 0 ||
    files.some(file => CARGO_INPUT.test(file) || file === WORKSPACE_GRAPH_SCRIPT);
  return {
    ...scopes, tier, production, defer, heavy_key, version_parent,
    fail_fast: pr && !decision.skip && tier === 'fast',
    matrix: matrixFor(scopes, tier, platformOnly),
    ...pkgSelection,
    workflow_changed,
    manifest_changed,
  };
}

function finalizeGate(decision, proof) {
  if (decision.version_parent && proof?.reuse === true && proof.versionReuse === true) {
    const scopes = { ...NONE, desktop: true };
    return { ...decision, ...scopes, tier: 'fast', matrix: matrixFor(scopes, 'fast'), reuse: true, 'release-reuse': false };
  }
  return {
    ...decision,
    reuse: !decision.version_parent && proof?.reuse === true,
    'release-reuse': !decision.version_parent && proof?.releaseReuse === true,
  };
}

async function resolveGate(env, discoverComparableRun) {
  const decision = await classifyEvent(env);
  const proof = discoverComparableRun && isMainPush(env)
    ? await discoverComparableRun({ sourceSha: env.GITHUB_SHA, versionParent: decision.version_parent })
    : undefined;
  return finalizeGate(decision, proof);
}

async function main(env = process.env) {
  const result = await resolveGate(env);
  if (env.GITHUB_OUTPUT) {
    // 字符串（tier）要原样输出，布尔与 matrix 才用 JSON，否则下游比较会带上引号。
    const encode = value => (typeof value === 'string' ? value : JSON.stringify(value));
    appendFileSync(env.GITHUB_OUTPUT, Object.entries(result)
      .map(([key, value]) => `${key}=${encode(value)}\n`).join(''));
  }
  console.log(JSON.stringify(result));
}

if (require.main === module) main();

module.exports = {
  CLASSIFIER_STATIC_PATHS,
  FULL_GATE_LABEL,
  buildReverseDeps,
  classify,
  detectPlatformOnly,
  gate,
  isPreflightOnly,
  matrixFor,
  resolveGate,
  selectPackages,
};
