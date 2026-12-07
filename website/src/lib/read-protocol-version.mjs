// @ts-check

/**
 * @param {string} source
 * @param {string} name
 */
export function readProtocolVersion(source, name) {
  const match = source.match(new RegExp(`^pub const ${name}: u(?:16|32) = ([0-9]+);\r?$`, 'm'));
  if (!match) throw new Error(`Could not read the Rust protocol constant ${name}`);
  return match[1];
}
