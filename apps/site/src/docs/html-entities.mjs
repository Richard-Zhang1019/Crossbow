const NAMED_ENTITIES = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: '"',
  apos: "'",
  nbsp: "\u00a0",
};

/**
 * Decode common HTML character references in a single pass so entities like
 * `&amp;#x26;` are never double-decoded.
 */
export function decodeHtmlEntities(text) {
  return String(text).replace(
    /&(?:#x([0-9a-fA-F]+)|#(\d+)|([a-zA-Z]+));/g,
    (match, hex, dec, named) => {
      if (hex) {
        const code = Number.parseInt(hex, 16);
        return Number.isInteger(code) && code >= 0 && code <= 0x10ffff
          ? String.fromCodePoint(code)
          : match;
      }
      if (dec) {
        const code = Number.parseInt(dec, 10);
        return Number.isInteger(code) && code >= 0 && code <= 0x10ffff
          ? String.fromCodePoint(code)
          : match;
      }
      if (named) {
        const lower = named.toLowerCase();
        if (Object.hasOwn(NAMED_ENTITIES, lower)) return NAMED_ENTITIES[lower];
      }
      return match;
    },
  );
}
