import test from 'node:test';
import assert from 'node:assert/strict';
import { RETIRED_TERMS, findRetiredTermsInHtml } from '../src/lib/retired-terms-gate.mjs';

test('RETIRED_TERMS contains all 10 banned legacy terms', () => {
  assert.deepEqual(RETIRED_TERMS, [
    'lyrel-server',
    'lyrel-core',
    'lyrel-protocol',
    'next-terminal',
    'terminal-runtime-v2',
    'server/next',
    'lyrel-next-v1',
    'Legacy sessions',
    'LYREL_NEXT_',
    'LYREL_LEGACY_DIR',
  ]);
});

test('passes clean compiled HTML page', () => {
  const html = `<!doctype html>
  <html lang="en">
    <head>
      <title>Architecture | lyrel</title>
      <meta name="description" content="Three-layer lyrel-runtime and lyrel-holder architecture." />
    </head>
    <body>
      <main class="sl-markdown-content">
        <h1>Architecture</h1>
        <p>Clients connect to <code>lyrel-runtime</code> using <code>LYREL_RUNTIME_STATE_DIR</code>.</p>
      </main>
    </body>
  </html>`;
  assert.deepEqual(findRetiredTermsInHtml(html), []);
});

test('detects every retired term in compiled HTML body, code, title, and meta description', () => {
  for (const term of RETIRED_TERMS) {
    const bodyHtml = `<!doctype html><html><body><main><p>Use <code>${term}</code> here.</p></main></body></html>`;
    const bodyHits = findRetiredTermsInHtml(bodyHtml);
    assert.equal(bodyHits.length, 1, `expected body match for ${term}`);
    assert.equal(bodyHits[0].term, term);

    const metaHtml = `<!doctype html><html><head><title>Doc</title><meta name="description" content="Migrating from ${term}"></head><body><main></main></body></html>`;
    const metaHits = findRetiredTermsInHtml(metaHtml);
    assert.equal(metaHits.length, 1, `expected meta description match for ${term}`);
    assert.equal(metaHits[0].term, term);
  }
});

test('exempts historical ADR citation links while still catching terms outside ADR citations', () => {
  const onlyAdrHtml = `<!doctype html>
  <html>
    <body>
      <main>
        <ul>
          <li>
            <a href="https://github.com/dlivxpr/lyrel/blob/main/docs/adr/0014-legacy-crate-retirement-via-foundation-and-host-split.md">
              ADR 0014: Retiring lyrel-server, lyrel-core, and lyrel-protocol
            </a>
          </li>
          <li>
            <span data-historical-adr="0009">Historical note referencing next-terminal and server/next</span>
          </li>
        </ul>
      </main>
    </body>
  </html>`;
  assert.deepEqual(findRetiredTermsInHtml(onlyAdrHtml), []);

  const leakedHtml = `<!doctype html>
  <html>
    <body>
      <main>
        <a href="https://github.com/dlivxpr/lyrel/blob/main/docs/adr/0014-legacy-crate-retirement-via-foundation-and-host-split.md">
          ADR 0014: Retiring lyrel-server
        </a>
        <p>Run <code>LYREL_NEXT_PORT=8080 lyrel-server</code> in production.</p>
      </main>
    </body>
  </html>`;
  const hits = findRetiredTermsInHtml(leakedHtml).map((h) => h.term);
  assert.deepEqual(hits, ['lyrel-server', 'LYREL_NEXT_']);
});
