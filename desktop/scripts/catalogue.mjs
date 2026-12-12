// Builds src/catalogue.json from a models.dev snapshot (MIT, https://models.dev).
// Usage: node scripts/catalogue.mjs path/to/api.json
// The app ships this file and never fetches the catalogue itself.
import { readFileSync, writeFileSync } from "node:fs";

const source = JSON.parse(readFileSync(process.argv[2], "utf8"));
/** Providers whose own SDK models.dev names, but which also serve the OpenAI chat API here. */
const compatible = {
  groq: "https://api.groq.com/openai/v1",
  xai: "https://api.x.ai/v1",
  cerebras: "https://api.cerebras.ai/v1",
  deepinfra: "https://api.deepinfra.com/v1/openai",
  togetherai: "https://api.together.xyz/v1",
  google: "https://generativelanguage.googleapis.com/v1beta/openai",
  openrouter: "https://openrouter.ai/api/v1",
};
const native = { anthropic: "anthropic", openai: "openai" };
const out = [];
for (const [id, p] of Object.entries(source)) {
  let kind = "custom";
  let api = p.api;
  if (native[id]) { kind = native[id]; api = ""; }
  else if (compatible[id]) api = compatible[id];
  else if (p.npm !== "@ai-sdk/openai-compatible" || !api || api.includes("{")) continue;
  const models = Object.values(p.models ?? {})
    .filter(m => m.tool_call && !m.status?.includes?.("deprecated"))
    .sort((a, b) => (b.release_date ?? "").localeCompare(a.release_date ?? ""))
    .map(m => {
      const row = [m.id, m.name === m.id ? 0 : m.name, m.limit?.context ?? 0, m.reasoning ? 1 : 0];
      if (m.cost && (m.cost.input || m.cost.output)) row.push(m.cost.input ?? 0, m.cost.output ?? 0);
      return row;
    });
  if (!models.length) continue;
  out.push({ id, name: p.name, kind, ...(api ? { api } : {}), ...(p.doc ? { doc: p.doc } : {}), local: /^http:\/\/(127\.0\.0\.1|localhost)/.test(api ?? "") || undefined, models });
}
out.sort((a, b) => a.name.localeCompare(b.name));
writeFileSync(new URL("../src/catalogue.json", import.meta.url), JSON.stringify(out));
console.log(`${out.length} providers, ${out.reduce((n, p) => n + p.models.length, 0)} models`);
