// Compiled-HTML retired-term blocklist gate for the Lyrel documentation site.
//
// Scans compiled HTML pages for banned legacy terms that must never regress
// into public documentation outside historical ADR citations.

import * as cheerio from 'cheerio';

export const RETIRED_TERMS = [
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
];

const HISTORICAL_ADR_HREF_RE = /(?:^|\/)docs\/adr\/\d{4}-[^"'#?]+\.md(?:#.*)?$/i;

function excerptAround(text, index, length) {
  const start = Math.max(0, index - 30);
  const end = Math.min(text.length, index + length + 30);
  return text.slice(start, end).replace(/\s+/g, ' ').trim();
}

/**
 * Inspect compiled HTML and return any retired terms appearing outside
 * historical ADR citations.
 *
 * @param {string} html
 * @returns {{ term: string, excerpt: string }[]}
 */
export function findRetiredTermsInHtml(html) {
  const $ = cheerio.load(html);

  // Strip executable/style blocks and historical ADR citations before scanning.
  $('script, style, [data-historical-adr]').remove();
  $('a[href]').each((_, el) => {
    const href = $(el).attr('href') ?? '';
    if (HISTORICAL_ADR_HREF_RE.test(href)) {
      $(el).remove();
    }
  });

  const sections = [
    $('title').text(),
    $('meta[name="description"]').attr('content') ?? '',
    $('body').text(),
  ];
  const combined = sections.filter(Boolean).join('\n');

  const hits = [];
  for (const term of RETIRED_TERMS) {
    const idx = combined.indexOf(term);
    if (idx !== -1) {
      hits.push({ term, excerpt: excerptAround(combined, idx, term.length) });
    }
  }
  return hits;
}
