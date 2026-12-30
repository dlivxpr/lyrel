export function fuzzyMatch(value: string, query: string): readonly number[] | null {
  const needle = query.trim().toLowerCase();
  if (!needle) return [];
  const hay = value.toLowerCase();
  const contiguous = hay.indexOf(needle);
  if (contiguous !== -1) return Array.from({ length: needle.length }, (_, i) => contiguous + i);
  const positions: number[] = [];
  let after = 0;
  for (const char of needle) {
    const index = hay.indexOf(char, after);
    if (index === -1) return null;
    positions.push(index);
    after = index + char.length;
  }
  return positions;
}

export function changeRequestQuery(query: string): { prefix: string; number: number } | null {
  const match = /^([#!])(\d+)$/.exec(query.trim());
  return match ? { prefix: match[1], number: Number(match[2]) } : null;
}
