import { invoke } from "@tauri-apps/api/core";
import { catalogue, describe } from "./catalogue";
import type { Step } from "./step";
import type { Action } from "./timeline";
import type { Entry } from "./team";

export type PhoneRow = { title: string; detail?: string; body?: string; value?: string };
type Skill = { name: string; description: string; source_title: string; risk: string; state: string };
type Server = { name: string; remote: boolean; disabled: string[]; trusted: boolean };
type Connection = { host: string; port: number; verdict: string; origin: { session: string | null; tool: string } };

// Keep inspection results out of the token stream until the user opens a page.
export async function inspectPhonePage(page: string, project: string, session: string | undefined,
  steps: Step[], actions: Action[], log: Entry[]): Promise<PhoneRow[]> {
  const request = { action: "list" };
  switch (page) {
    case "skills": {
      const { skills } = await invoke<{ skills: Skill[] }>("skill_data", { project, request });
      return skills.map(item => ({ title: item.name, detail: [item.source_title, item.state, item.risk].join(" · "), body: item.description }));
    }
    case "mcp": {
      const { servers } = await invoke<{ servers: Server[] }>("mcp_data", { project, request });
      return servers.map(item => ({
        title: item.name, detail: [item.remote ? "Remote" : "Local", item.trusted ? "Trusted hints" : "Review required"].join(" · "),
        body: item.disabled.length ? "Disabled tools\n" + item.disabled.join("\n") : "All tools enabled",
      }));
    }
    case "network": {
      const data = await invoke<{ supported: boolean; policy: { offline: boolean }; connections: Connection[] }>("network_data");
      if (!data.supported) return [{ title: "Network monitoring is unavailable on this computer." }];
      const rows = data.connections.filter(item => session && item.origin.session === session).reverse()
        .map(item => ({ title: item.host + ":" + item.port, detail: item.origin.tool + " · " + item.verdict }));
      return [{ title: data.policy.offline ? "Offline mode" : "Network enabled" }, ...rows];
    }
    case "timeline":
      return actions.slice().reverse().map(item => ({
        title: item.name, detail: item.kind + " · " + item.duration_ms + " ms", body: item.result,
      }));
    case "steps":
      return steps.slice().reverse().map(item => ({
        title: item.title, detail: item.error ? "Failed" : item.content === undefined ? "Working" : "Done", body: item.content,
      }));
    case "log":
      return log.slice().reverse().map(item => ({ title: "Agent " + item.id, detail: item.kind, body: item.text }));
    default: throw "Unknown page.";
  }
}

type Source = { provider: string; base: string };
export async function modelsFor(source: Source) {
  const listing = (await catalogue()).find(entry => entry.kind === source.provider &&
    (entry.kind !== "custom" || entry.api === source.base.replace(/\/+$/, "")));
  return listing?.models.map(model => ({ title: model.name, detail: describe(model), value: model.id })) ?? [];
}

export function boundedRows(rows: PhoneRow[]) {
  const result: PhoneRow[] = [];
  let budget = 160000;
  for (const row of rows) {
    const item = { ...row, title: row.title.slice(0, 500), detail: row.detail?.slice(0, 500),
      body: row.body && row.body.length > 12000 ? row.body.slice(0, 12000) + "\n…" : row.body };
    budget -= new TextEncoder().encode(JSON.stringify(item)).length + 1;
    if (budget < 0) {
      result.push({ title: "Open Eviq on your computer to see more." });
      break;
    }
    result.push(item);
  }
  return result;
}
