#!/usr/bin/env node
// Static-output verification for the Lyrel documentation site (spec #498,
// ticket #499). This is the top-level test seam: it inspects only the
// compiled site in dist/ — never Astro/Starlight implementation internals.
//
// Checks:
//   1. Chinese/English route parity (1:1, including 404 and redirect pages).
//   2. Zero Starlight untranslated-fallback notices.
//   3. Correct <html lang> per locale and a working language switcher.
//   4. Per-section sidebar isolation: section switching lives only in the
//      top navigation; sidebar tree and prev/next pagination never leak into
//      another section.
//   5. Internal link integrity under the base path: every root-relative
//      href/src is base-prefixed and resolves to a real file in dist/;
//      fragment links resolve to real element ids; no bare relative links.
//   6. Internal engineering documents are excluded from the public site.
//   7. Pagefind search artifacts exist for both languages.
//   8. Legacy redirect pages (when active) refresh to existing base-prefixed
//      targets.
//
// Usage: npm run build && npm run verify

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import * as cheerio from 'cheerio';
import {
  INTERNAL_ROUTE_PREFIXES,
  LEGACY_LINK_REDIRECTS,
  SECTIONS,
  SITE_BASE,
} from '../src/lib/site-structure.mjs';
import { readProtocolVersion } from '../src/lib/read-protocol-version.mjs';
import { RETIRED_TERMS, findRetiredTermsInHtml } from '../src/lib/retired-terms-gate.mjs';

const ROOT = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
const DIST = path.join(ROOT, 'dist');
const BASE = SITE_BASE;
const REQUIRED_ROUTES = [
  '', 'guide', 'cli', 'reference', 'developers', 'introduction',
  ...['installation', 'first-launch', 'concepts'].map((name) => `getting-started/${name}`),
  ...['tabs-and-splits', 'sidebar', 'search-everywhere', 'search', 'side-panel', 'blocks-and-roaming'].map((name) => `window/${name}`),
  ...['prompt', 'history', 'selection-and-clipboard', 'links', 'mouse-and-scrolling', 'surfaces-and-lenses'].map((name) => `terminal/${name}`),
  ...['overview', 'status', 'sessions', 'orchestration', 'inbox-and-mcp'].map((name) => `agents/${name}`),
  ...['ssh', 'sftp', 'port-forwarding', 'workspaces'].map((name) => `remote/${name}`),
  ...['source-control', 'diffs', 'worktrees', 'patch-approval'].map((name) => `git/${name}`),
  ...['settings', 'themes', 'fonts', 'keybindings', 'layouts-and-plugins'].map((name) => `customization/${name}`),
  ...['overview', 'reference', 'agent-skill'].map((name) => `cli/${name}`),
  ...['configuration', 'keyboard-shortcuts', 'shell-integration', 'updates', 'privacy', 'troubleshooting'].map((name) => `reference/${name}`),
  ...['architecture', 'building', 'testing', 'protocol', 'contributing'].map((name) => `developers/${name}`),
];

let failures = 0;
let checks = 0;

function fail(message) {
  failures += 1;
  console.error(`  ✗ ${message}`);
}

function ok(message) {
  console.log(`  ✓ ${message}`);
}

function check(condition, message) {
  checks += 1;
  if (!condition) fail(message);
  return condition;
}

function walk(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const abs = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walk(abs));
    else out.push(abs);
  }
  return out;
}

function toPosix(p) {
  return p.split(path.sep).join('/');
}

/** dist file -> { locale: 'root' | 'en', route: locale-less route } */
function classify(file) {
  const rel = toPosix(path.relative(DIST, file));
  let locale = 'root';
  let rest = rel;
  if (rel === 'en' || rel.startsWith('en/')) {
    locale = 'en';
    rest = rel === 'en' ? '' : rel.slice(3);
  }
  let route;
  if (rest === 'index.html') route = '/';
  else if (rest.endsWith('/index.html')) route = `/${rest.slice(0, -'/index.html'.length)}/`;
  else route = `/${rest}`;
  return { locale, route };
}

function sectionOf(route) {
  const first = route.split('/').filter(Boolean)[0] ?? '';
  for (const section of SECTIONS) {
    if (section.prefixes.includes(first)) return section.id;
  }
  return null;
}

function localeBase(locale) {
  return locale === 'en' ? `${BASE}/en` : BASE;
}

/** Resolve a base-stripped site path to a dist file, or null. */
function resolveDistFile(sitePath) {
  const clean = sitePath.replace(/^\/+/, '');
  const candidates = [];
  if (clean === '' ) candidates.push('index.html');
  else if (clean.endsWith('/')) candidates.push(`${clean}index.html`);
  else {
    candidates.push(clean);
    candidates.push(`${clean}/index.html`);
  }
  for (const candidate of candidates) {
    const abs = path.join(DIST, candidate);
    if (fs.existsSync(abs) && fs.statSync(abs).isFile()) return abs;
  }
  return null;
}

const htmlCache = new Map();
function loadHtml(file) {
  if (!htmlCache.has(file)) {
    htmlCache.set(file, cheerio.load(fs.readFileSync(file, 'utf8')));
  }
  return htmlCache.get(file);
}

function isRedirectPage($) {
  return $('meta[http-equiv="refresh"]').length > 0;
}

function splitHref(href) {
  const match = /^([^?#]*)(?:\?[^#]*)?(?:#([\s\S]*))?$/.exec(href);
  return { path: match[1], fragment: match[2] ? decodeURIComponent(match[2]) : null };
}

// ---------------------------------------------------------------------------

console.log('Lyrel docs static-output verification');
console.log(`dist: ${DIST}\n`);

if (!fs.existsSync(DIST)) {
  console.error('✗ dist/ does not exist — run `npm run build` first.');
  process.exit(1);
}

const allFiles = walk(DIST);
const htmlFiles = allFiles.filter((file) => file.endsWith('.html'));
const pages = htmlFiles.map((file) => ({ file, ...classify(file) }));
const contentPages = pages.filter((page) => !isRedirectPage(loadHtml(page.file)));
const redirectPages = pages.filter((page) => isRedirectPage(loadHtml(page.file)));
for (const locale of ['root', 'en']) {
  const routes = new Set(contentPages.filter((page) => page.locale === locale).map((page) => page.route));
  for (const slug of REQUIRED_ROUTES) {
    const route = slug ? `/${slug}/` : '/';
    check(routes.has(route), `required public page missing: ${locale}:${route}`);
  }
}

// --- 1. Route parity -------------------------------------------------------
console.log('\n[1] Chinese/English route parity');
{
  const rootRoutes = new Set(
    pages.filter((p) => p.locale === 'root' && p.route !== '/404.html').map((p) => p.route),
  );
  const enRoutes = new Set(
    pages.filter((p) => p.locale === 'en' && p.route !== '/404.html').map((p) => p.route),
  );
  const missingEn = [...rootRoutes].filter((route) => !enRoutes.has(route));
  const missingZh = [...enRoutes].filter((route) => !rootRoutes.has(route));
  check(
    missingEn.length === 0,
    `routes missing English version: ${missingEn.join(', ')}`,
  );
  check(
    missingZh.length === 0,
    `routes missing Chinese version: ${missingZh.join(', ')}`,
  );
  if (missingEn.length === 0 && missingZh.length === 0) {
    ok(`${rootRoutes.size} routes per locale, 1:1 parity`);
  }
}

// --- 2. Zero untranslated-fallback notices ---------------------------------
console.log('\n[2] Untranslated-fallback notices');
{
  const markers = [
    'This content is not available in your language yet.',
    '此内容尚不支持你的语言。',
  ];
  let flagged = 0;
  for (const page of pages) {
    const html = fs.readFileSync(page.file, 'utf8');
    for (const marker of markers) {
      if (html.includes(marker)) {
        fail(`fallback notice on ${toPosix(path.relative(DIST, page.file))}`);
        flagged += 1;
      }
    }
  }
  if (flagged === 0) ok('no Starlight fallback notices in any page');
}

// --- 3. Locale chrome ------------------------------------------------------
console.log('\n[3] Locale chrome (html lang, language switcher)');
{
  for (const page of contentPages) {
    const $ = loadHtml(page.file);
    const lang = $('html').attr('lang');
    const expected = page.locale === 'en' ? 'en' : 'zh-CN';
    check(
      lang === expected,
      `${page.route} (${page.locale}): <html lang="${lang}">, expected "${expected}"`,
    );
    const switcher = $('starlight-lang-select select');
    check(
      switcher.length > 0,
      `${page.route} (${page.locale}): missing language switcher`,
    );
    if (switcher.length > 0) {
      const values = switcher.find('option').map((_, opt) => $(opt).attr('value') ?? '').get();
      check(
        values.length >= 2 && values.every((value) => value.startsWith(`${BASE}/`) || value === `${BASE}/`),
        `${page.route} (${page.locale}): language switcher options not base-prefixed: ${values.join(', ')}`,
      );
    }
  }
  ok('locale chrome checked on all content pages');
}

// --- 4. Per-section sidebar isolation --------------------------------------
console.log('\n[4] Section isolation (sidebar tree and pagination)');
{
  for (const page of contentPages) {
    const $ = loadHtml(page.file);
    const sidebar = $('nav.sidebar');
    if (sidebar.length === 0) continue; // splash homepage / 404 have no sidebar
    const label = `${page.route} (${page.locale})`;

    check(
      $('nav.sidebar ul.starlight-sidebar-topics').length === 0,
      `${label}: sidebar duplicates the top-level section navigation`,
    );

    const section = sectionOf(page.route);
    if (!section) continue;
    const allowed = new Set(SECTIONS.find((entry) => entry.id === section).prefixes);

    const treeLinks = $('nav.sidebar a')
      .filter((_, el) => $(el).closest('ul.starlight-sidebar-topics').length === 0)
      .filter((_, el) => $(el).closest('.mobile-preferences').length === 0)
      .map((_, el) => $(el).attr('href') ?? '')
      .get();
    for (const href of treeLinks) {
      const { path: linkPath } = splitHref(href);
      if (!check(linkPath.startsWith(`${localeBase(page.locale)}/`), `${label}: sidebar link not locale/base-prefixed: ${href}`)) continue;
      const localeLess = linkPath.slice(localeBase(page.locale).length).replace(/^\/+|\/+$/g, '');
      const first = localeLess.split('/')[0] ?? '';
      check(
        allowed.has(first),
        `${label}: sidebar leaks other section: ${href}`,
      );
    }

    for (const rel of ['prev', 'next']) {
      const href = $(`.pagination-links a[rel="${rel}"]`).attr('href');
      if (!href) continue;
      const { path: linkPath } = splitHref(href);
      const localeLess = linkPath.slice(localeBase(page.locale).length).replace(/^\/+|\/+$/g, '');
      const first = localeLess.split('/')[0] ?? '';
      check(
        allowed.has(first),
        `${label}: pagination ${rel} leaks other section: ${href}`,
      );
    }
  }
  ok('section isolation checked on all pages with a sidebar');
}

// --- 5. Link and asset integrity -------------------------------------------
console.log('\n[5] Link and asset integrity under the base path');
{
  let linkCount = 0;
  const anchorTargets = new Map();

  function anchorExists(file, fragment) {
    if (!anchorTargets.has(file)) {
      const $ = loadHtml(file);
      const ids = new Set();
      $('[id]').each((_, el) => {
        const id = $(el).attr('id');
        if (id) ids.add(id);
      });
      anchorTargets.set(file, ids);
    }
    return anchorTargets.get(file).has(fragment);
  }

  for (const page of contentPages) {
    const $ = loadHtml(page.file);
    const label = `${page.route} (${page.locale})`;
    const refs = [];
    $('a[href]').each((_, el) => refs.push({ kind: 'a[href]', value: $(el).attr('href') }));
    $('img[src]').each((_, el) => refs.push({ kind: 'img[src]', value: $(el).attr('src') }));
    $('source[src]').each((_, el) => refs.push({ kind: 'source[src]', value: $(el).attr('src') }));
    $('script[src]').each((_, el) => refs.push({ kind: 'script[src]', value: $(el).attr('src') }));
    $('link[href]').each((_, el) => refs.push({ kind: 'link[href]', value: $(el).attr('href') }));

    for (const { kind, value } of refs) {
      if (!value) continue;
      check(!/^https:\/\/github\.com\/dlivxpr\/lyrel\/blob\/main\/docs\/.*\.mdx(?:#|$)/.test(value), `${label}: link to retired public source: ${value}`);
      if (/^(https?:|mailto:|tel:|data:|blob:)/i.test(value)) continue;
      linkCount += 1;
      if (value.startsWith('#')) {
        const fragment = decodeURIComponent(value.slice(1));
        check(anchorExists(page.file, fragment), `${label}: broken same-page anchor ${value}`);
        continue;
      }
      if (!value.startsWith('/')) {
        fail(`${label}: bare relative ${kind}="${value}" (write root-relative links)`);
        continue;
      }
      if (value !== BASE && !value.startsWith(`${BASE}/`)) {
        fail(`${label}: ${kind} missing base prefix: ${value}`);
        continue;
      }
      const { path: sitePath, fragment } = splitHref(value.slice(BASE.length) || '/');
      const target = resolveDistFile(sitePath);
      if (!check(target !== null, `${label}: ${kind} resolves to nothing in dist: ${value}`)) continue;
      if (fragment && target.endsWith('.html')) {
        check(anchorExists(target, fragment), `${label}: broken anchor ${value}`);
      }
    }
  }
  ok(`${linkCount} internal references checked`);
}

// --- 6. Internal engineering documents excluded -----------------------------
console.log('\n[6] Internal document exclusion');
{
  for (const page of pages) {
    const localeLess = page.route.replace(/^\/+|\/+$/g, '');
    for (const prefix of INTERNAL_ROUTE_PREFIXES) {
      check(
        localeLess !== prefix && !localeLess.startsWith(`${prefix}/`),
        `internal document leaked into the site: ${page.route} (${page.locale})`,
      );
    }
  }
  const markdownFiles = allFiles.filter((file) => /\.mdx?$/.test(file));
  check(markdownFiles.length === 0, `raw Markdown files in dist: ${markdownFiles.join(', ')}`);
  ok('no internal routes or raw Markdown in dist');
}

// --- 7. Pagefind artifacts ---------------------------------------------------
console.log('\n[7] Pagefind search artifacts');
{
  check(fs.existsSync(path.join(DIST, 'pagefind', 'pagefind.js')), 'dist/pagefind/pagefind.js missing');
  const indexDir = path.join(DIST, 'pagefind', 'index');
  const shards = fs.existsSync(indexDir) ? fs.readdirSync(indexDir) : [];
  const languages = new Set(shards.map((name) => name.split('_')[0]));
  check(shards.length > 0, 'no Pagefind index shards found');
  check(
    [...languages].some((lang) => lang.startsWith('en')),
    `no English Pagefind shard (found: ${[...languages].join(', ')})`,
  );
  check(
    [...languages].some((lang) => lang.startsWith('zh')),
    `no Chinese Pagefind shard (found: ${[...languages].join(', ')})`,
  );
  ok(`Pagefind shards: ${[...languages].join(', ')}`);
}

// --- 8. Legacy redirect pages ------------------------------------------------
console.log('\n[8] Legacy redirect pages');
{
  const active = LEGACY_LINK_REDIRECTS.filter((entry) => {
    const target = entry.to.replace(/^\/+|\/+$/g, '');
    return resolveDistFile(`${target}/`) !== null || resolveDistFile(target) !== null;
  });
  for (const entry of active) {
    for (const locale of ['root', 'en']) {
      const prefix = locale === 'en' ? '/en' : '';
      const source = `${prefix}${entry.from}`.replace(/^\/+|\/+$/g, '');
      const file = resolveDistFile(`${source}/`);
      if (!check(file !== null, `redirect page missing for ${prefix}${entry.from}`)) continue;
      const $ = loadHtml(file);
      const content = $('meta[http-equiv="refresh"]').attr('content') ?? '';
      const expected = `${localeBase(locale)}${entry.to}/`;
      check(
        content.includes(`url=${expected}`) || content.includes(`URL=${expected}`),
        `redirect ${prefix}${entry.from} -> unexpected target: ${content}`,
      );
    }
  }
  ok(`${active.length} legacy redirects active and valid`);
}

// --- 9. Homepage entry points -------------------------------------------------
console.log('\n[9] Homepage section entry points');
{
  for (const locale of ['root', 'en']) {
    const file = resolveDistFile(locale === 'en' ? 'en/' : '');
    if (!check(file !== null, `homepage missing for locale ${locale}`)) continue;
    const $ = loadHtml(file);
    const hrefs = $('a[href]').map((_, el) => $(el).attr('href') ?? '').get();
    const base = localeBase(locale);
    for (const section of SECTIONS) {
      check(
        hrefs.includes(`${base}/${section.dir}/`),
        `homepage (${locale}) missing entry point to ${base}/${section.dir}/`,
      );
    }
  }
  ok('homepage links to all four sections in both locales');
}

console.log('\n[10] Top-level section navigation');
for (const page of contentPages) {
  const $ = loadHtml(page.file);
  const nav = $('nav[aria-label="文档栏目"], nav[aria-label="Documentation sections"]');
  const links = nav.find('a[href]');
  check(links.length === 4, `${page.route} (${page.locale}): expected four top navigation links`);
  for (const section of SECTIONS) {
    const href = `${localeBase(page.locale)}/${section.dir}/`;
    const link = links.toArray().find((link) => $(link).attr('href') === href);
    check(link, `${page.route}: top navigation missing ${href}`);
    if (link) check($(link).find('svg path').length > 0, `${page.route}: ${section.id} icon is missing`);
  }
  $('.sl-markdown-content .card svg.icon').each((_, icon) => {
    check($(icon).find('path').length > 0, `${page.route} (${page.locale}): card icon is empty`);
  });
  $('.sl-markdown-content a[href]').each((_, link) => {
    const href = $(link).attr('href');
    if (!href?.startsWith(`${BASE}/`) || href.startsWith(`${BASE}/assets/`)) return;
    const target = resolveDistFile(splitHref(href.slice(BASE.length)).path);
    if (target?.endsWith('.html')) {
      check(classify(target).locale === page.locale, `${page.route} (${page.locale}): body link changes language: ${href}`);
    }
  });
}

console.log('\n[11] Published protocol versions');
{
  const wireSource = new URL('../../crates/lyrel-wire/src/', import.meta.url);
  const push = readProtocolVersion(fs.readFileSync(new URL('push.rs', wireSource), 'utf8'), 'VERSION');
  const holder = readProtocolVersion(fs.readFileSync(new URL('holder.rs', wireSource), 'utf8'), 'VERSION');
  const runtimeName = 'lyrel-runtime';
  const protocolRoutes = new Set(['/developers/architecture/', '/developers/protocol/', '/remote/workspaces/', '/cli/reference/']);
  const previousFailures = failures;

  for (const page of contentPages) {
    if (!protocolRoutes.has(page.route)) continue;
    const $ = loadHtml(page.file);
    const label = `${page.route} (${page.locale})`;
    const body = $('.sl-markdown-content');
    const code = body.find('code').map((_, el) => $(el).text()).get();

    switch (page.route) {
      case '/developers/architecture/':
      case '/developers/protocol/': {
        const protocolPage = page.route === '/developers/protocol/';
        const column = protocolPage ? 2 : 1;
        for (const [dialect, version] of [['push', push], ['holder', holder]]) {
          const row = body.find('table tr').filter((_, el) => $(el).children('td').first().text() === dialect);
          check(row.length === 1 && row.children('td').eq(column).text() === version,
            `${label}: expected the current ${dialect} version ${version}`);
        }
        check(code.includes(runtimeName), `${label}: missing current runtime name ${runtimeName}`);
        if (protocolPage) {
          check(code.includes(`${runtimeName}.exe`), `${label}: missing current Windows runtime name ${runtimeName}.exe`);
        }
        break;
      }
      case '/remote/workspaces/':
        check(code.includes(`~/.local/share/lyrel/bin/${runtimeName}`), `${label}: missing current Unix/WSL install path`);
        check(code.includes(`AppData\\Local\\lyrel\\bin\\${runtimeName}.exe`), `${label}: missing current Windows install path`);
        break;
      case '/cli/reference/': {
        const href = `${localeBase(page.locale)}/developers/protocol/#current-versions`;
        check(body.find(`a[href="${href}"]`).length > 0, `${label}: missing the link to current protocol versions`);
        break;
      }
    }
  }
  if (failures === previousFailures) {
    ok(`checked protocol references in both locales against push ${push}, holder ${holder}, and ${runtimeName}`);
  }
}

console.log('\n[12] Retired-term blocklist in compiled HTML');
{
  let flagged = 0;
  for (const page of contentPages) {
    const html = fs.readFileSync(page.file, 'utf8');
    const hits = findRetiredTermsInHtml(html);
    for (const hit of hits) {
      fail(`${page.route} (${page.locale}): retired term "${hit.term}" found outside historical ADR citations (${hit.excerpt})`);
      flagged += 1;
    }
    checks += 1;
  }
  if (flagged === 0) {
    ok(`zero banned retired terms (${RETIRED_TERMS.length} terms checked across ${contentPages.length} pages)`);
  }
}

// --- Summary -----------------------------------------------------------------
console.log(
  `\n${failures === 0 ? '✓ PASSED' : '✗ FAILED'}: ${checks} checks, ${failures} failure(s), ` +
    `${contentPages.length} content pages, ${redirectPages.length} redirect pages.`,
);
process.exit(failures === 0 ? 0 : 1);
