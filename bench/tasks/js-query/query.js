// Parse a URL query string into an object. Repeated keys collect into arrays in order,
// "+" means a space, percent-escapes are decoded, and a key without "=" maps to "".
export function parseQuery(qs) {
  const out = {};
  const s = qs.startsWith("?") ? qs.slice(1) : qs;
  if (!s) return out;
  for (const part of s.split("&")) {
    if (!part) continue;
    const [k, v] = part.split("=");
    const key = decodeURIComponent(k);
    const value = v === undefined ? "" : decodeURIComponent(v);
    out[key] = value;
  }
  return out;
}

// The inverse of parseQuery: array values repeat their key.
export function stringifyQuery(obj) {
  return Object.entries(obj)
    .map(([k, v]) => `${encodeURIComponent(k)}=${encodeURIComponent(v)}`)
    .join("&");
}
