'use strict';

const assert = require('node:assert/strict');
const { spawn, spawnSync } = require('node:child_process');
const { createHash } = require('node:crypto');
const { mkdtempSync, mkdirSync, writeFileSync, readFileSync, copyFileSync, existsSync, rmSync } = require('node:fs');
const { tmpdir } = require('node:os');
const path = require('node:path');
const { test } = require('node:test');

const root = path.resolve(__dirname, '../..');
const wrapper = path.join(root, 'scripts/cargo-windows.ps1');
const runner = path.join(root, 'scripts/cargo-windows-runner.ps1');
const pin = JSON.parse(readFileSync(path.join(root, 'assets/windows/conpty/manifest.json'), 'utf8'));
const runtimeFiles = { ...pin.files.x64, 'LICENSE-ConPTY.txt': pin.licenseSha256 };
const windows = process.platform === 'win32';

function assertPrivateConpty(directory) {
  for (const [name, hash] of Object.entries(runtimeFiles)) {
    const file = path.join(directory, 'conpty', pin.packageVersion, name);
    assert.equal(createHash('sha256').update(readFileSync(file)).digest('hex').toUpperCase(), hash, file);
    assert.equal(existsSync(path.join(directory, name)), false, `unexpected flat ${name}`);
  }
}

function fixture(t) {
  const dir = mkdtempSync(path.join(tmpdir(), 'lyrel-cargo-wrapper-'));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const bin = path.join(dir, 'bin');
  mkdirSync(bin);
  // This executable models Cargo's public JSON stream, not wrapper internals.
  writeFileSync(path.join(bin, 'cargo.cmd'), '@echo off\r\nnode "%~dp0cargo.cjs" %*\r\n');
  writeFileSync(path.join(bin, 'cargo.cjs'), `
    const fs = require('node:fs');
    fs.appendFileSync(process.env.CARGO_FIXTURE_CALLS, JSON.stringify(process.argv.slice(2)) + '\\n');
    if (process.env.CARGO_FIXTURE_NEXTEST_METADATA) {
      if (process.argv[2] === 'nextest' && process.argv[3] === 'list') {
        process.stdout.write(fs.readFileSync(process.env.CARGO_FIXTURE_NEXTEST_METADATA, 'utf8'));
        process.exitCode = 0;
        return;
      }
      if (process.argv[2] === 'nextest' && process.argv[3] === 'run' && process.env.CARGO_FIXTURE_CAPTURED_METADATA) {
        const index = process.argv.indexOf('--binaries-metadata');
        if (index < 0 || !process.argv[index + 1]) process.exit(73);
        fs.copyFileSync(process.argv[index + 1], process.env.CARGO_FIXTURE_CAPTURED_METADATA);
        process.exitCode = 0;
        return;
      }
      process.exit(72);
    }
    if (process.env.CARGO_FIXTURE_ARTIFACT) {
      console.log(JSON.stringify({ reason: 'compiler-artifact', executable: process.env.CARGO_FIXTURE_ARTIFACT }));
    }
    console.log(JSON.stringify({ reason: 'compiler-message', message: { rendered: 'fixture diagnostic\\n' } }));
    console.log('fixture non-JSON output');
    if (process.env.CARGO_FIXTURE_RELEASE) {
      const deadline = Date.now() + 5000;
      const timer = setInterval(() => {
        if (fs.existsSync(process.env.CARGO_FIXTURE_RELEASE)) { clearInterval(timer); process.exit(0); }
        if (Date.now() > deadline) { clearInterval(timer); process.exit(71); }
      }, 20);
    } else {
      setTimeout(() => process.exit(Number(process.env.CARGO_FIXTURE_EXIT || 0)), 10);
    }
  `);
  return {
    dir,
    env: {
      ...process.env,
      PATH: `${bin}${path.delimiter}${process.env.PATH}`,
      CARGO_FIXTURE_CALLS: path.join(dir, 'calls.jsonl'),
    },
  };
}

test('Windows Cargo wrapper streams rendered diagnostics before Cargo exits', { skip: !windows }, async (t) => {
  const f = fixture(t);
  const outputDirectory = path.join(f.dir, 'custom build output');
  mkdirSync(outputDirectory);
  f.env.CARGO_FIXTURE_ARTIFACT = path.join(outputDirectory, 'lyrel-app.exe');
  f.env.CARGO_FIXTURE_RELEASE = path.join(f.dir, 'diagnostic-received');
  const child = spawn('pwsh', ['-NoProfile', '-File', wrapper, 'test', '--locked', '--lib'], {
    cwd: root, env: f.env, stdio: ['ignore', 'pipe', 'pipe'],
  });
  let output = '';
  let released = false;
  for (const stream of [child.stdout, child.stderr]) stream.on('data', (bytes) => {
    output += bytes;
    if (output.includes('fixture diagnostic') && !released) {
      released = true;
      writeFileSync(f.env.CARGO_FIXTURE_RELEASE, 'continue');
    }
  });
  const code = await new Promise((resolve, reject) => {
    child.on('error', reject);
    child.on('close', resolve);
  });
  assert.equal(code, 0, output);
  assert.equal(released, true, output);
  assert.match(output, /fixture non-JSON output/);
  assert.doesNotMatch(output, /"reason":"compiler-message"/, 'diagnostics must be rendered, not leaked as JSON');
  const calls = readFileSync(f.env.CARGO_FIXTURE_CALLS, 'utf8').trim().split('\n').map(JSON.parse);
  assert.equal(calls.length, 1, 'test execution must not invoke Cargo a second time');
  assert.ok(calls[0].includes('profile.test.package.lyrel.opt-level=0'));
  assertPrivateConpty(outputDirectory);
});

test('Windows Cargo wrapper preserves a failed Cargo exit status', { skip: !windows }, (t) => {
  const f = fixture(t);
  const result = spawnSync('pwsh', ['-NoProfile', '-File', wrapper, 'build', '--locked'], {
    cwd: root, env: { ...f.env, CARGO_FIXTURE_EXIT: '37' }, encoding: 'utf8',
  });
  assert.equal(result.status, 37, result.stdout + result.stderr);
  const args = JSON.parse(readFileSync(f.env.CARGO_FIXTURE_CALLS, 'utf8').trim());
  assert.ok(!args.some(arg => arg.startsWith('profile.test.')));
});

test('Windows Cargo runner stages the private runtime before the test starts', { skip: !windows }, (t) => {
  const f = fixture(t);
  const probe = path.join(f.dir, 'runtime probe.ps1');
  const checks = Object.keys(runtimeFiles).map(name =>
    `if (-not (Test-Path -LiteralPath (Join-Path $PSScriptRoot 'conpty/${pin.packageVersion}/${name}') -PathType Leaf)) { exit 37 }`
  );
  writeFileSync(probe, [...checks, 'exit 0'].join('\n'));
  const result = spawnSync('pwsh', ['-NoProfile', '-File', runner, probe], {
    cwd: root, env: f.env, encoding: 'utf8',
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assertPrivateConpty(f.dir);
});

test('Windows nextest stages the private runtime for test and non-test binaries', { skip: !windows }, (t) => {
  const f = fixture(t);
  const target = path.join(f.dir, 'custom target');
  const profile = path.join(target, 'custom-debug');
  const deps = path.join(profile, 'deps');
  mkdirSync(deps, { recursive: true });
  f.env.CARGO_FIXTURE_NEXTEST_METADATA = path.join(f.dir, 'binaries.json');
  writeFileSync(f.env.CARGO_FIXTURE_NEXTEST_METADATA, JSON.stringify({
    'rust-binaries': { 'test-bin': { 'binary-path': path.join(deps, 'test-bin.exe') } },
    'rust-build-meta': {
      'target-directory': target,
      'non-test-binaries': { 'fixture-package': [{ path: 'custom-debug/lyrel-app.exe' }] },
    },
  }));
  const result = spawnSync('pwsh', ['-NoProfile', '-File', wrapper, 'nextest', 'run', '--no-run'], {
    cwd: root, env: f.env, encoding: 'utf8',
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  assertPrivateConpty(deps);
  assertPrivateConpty(profile);
});

test('Windows nextest prunes static-only linked-paths while keeping DLL directories', { skip: !windows }, (t) => {
  const f = fixture(t);
  const target = path.join(f.dir, 'target');
  const deps = path.join(target, 'debug', 'deps');
  const staticOnly = path.join(target, 'debug', 'build', 'tree-sitter-demo', 'out');
  const withDll = path.join(target, 'debug', 'build', 'webview2-com-sys', 'out', 'x64');
  mkdirSync(deps, { recursive: true });
  mkdirSync(staticOnly, { recursive: true });
  mkdirSync(withDll, { recursive: true });
  writeFileSync(path.join(staticOnly, 'grammar.lib'), 'static');
  writeFileSync(path.join(withDll, 'WebView2Loader.dll'), 'dll');
  f.env.CARGO_FIXTURE_NEXTEST_METADATA = path.join(f.dir, 'binaries.json');
  f.env.CARGO_FIXTURE_CAPTURED_METADATA = path.join(f.dir, 'captured.json');
  writeFileSync(f.env.CARGO_FIXTURE_NEXTEST_METADATA, JSON.stringify({
    'rust-binaries': { 'test-bin': { 'binary-path': path.join(deps, 'test-bin.exe') } },
    'rust-build-meta': {
      'target-directory': target,
      'non-test-binaries': {},
      'linked-paths': [
        'debug/build/tree-sitter-demo/out',
        'debug/build/webview2-com-sys/out/x64',
        'debug/build/missing/out',
      ],
    },
  }));
  const result = spawnSync('pwsh', ['-NoProfile', '-File', wrapper, 'nextest', 'run'], {
    cwd: root, env: f.env, encoding: 'utf8',
  });
  assert.equal(result.status, 0, result.stdout + result.stderr);
  const captured = JSON.parse(readFileSync(f.env.CARGO_FIXTURE_CAPTURED_METADATA, 'utf8'));
  assert.deepEqual(captured['rust-build-meta']['linked-paths'], ['debug/build/webview2-com-sys/out/x64']);
});

test('Windows Cargo wrapper rejects equal-length corruption before invoking Cargo', { skip: !windows }, (t) => {
  const f = fixture(t);
  const prepared = path.resolve(root, process.env.LYREL_CONPTY_DIR || '.conpty');
  const isolated = path.join(f.dir, 'prepared');
  mkdirSync(path.join(isolated, 'x64'), { recursive: true });
  for (const file of ['x64/conpty.dll', 'x64/OpenConsole.exe', 'LICENSE-ConPTY.txt']) {
    copyFileSync(path.join(prepared, file), path.join(isolated, file));
  }
  const dll = path.join(isolated, 'x64/conpty.dll');
  const bytes = readFileSync(dll);
  bytes[bytes.length - 1] ^= 1;
  writeFileSync(dll, bytes);
  const result = spawnSync('pwsh', ['-NoProfile', '-File', wrapper, 'build', '--locked'], {
    cwd: root, env: { ...f.env, LYREL_CONPTY_DIR: isolated }, encoding: 'utf8',
  });
  assert.notEqual(result.status, 0);
  assert.match(result.stdout + result.stderr, /missing or mismatched ConPTY file/);
  assert.equal(existsSync(f.env.CARGO_FIXTURE_CALLS), false);
});
