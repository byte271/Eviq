import { invoke } from "@tauri-apps/api/core";
import { For, Show, createSignal, onMount } from "solid-js";
import { Select } from "./select";
import "./network.css";
import { Group, Setting, Toggle } from "./settings";
import Page from "./page";
import "./mcp.css";

type Server = { name: string; remote: boolean; trusted: boolean; disabled: string[] };
type Source = "claude-code" | "cursor" | "codex" | "open-code";
type Preview = { digest: string; servers: Record<string, { command?: string; args?: string[]; url?: string }>; skipped: string[] };
const sources: { value: Source; label: string }[] = [
  { value: "claude-code", label: "Claude Code" }, { value: "cursor", label: "Cursor" },
  { value: "codex", label: "Codex" }, { value: "open-code", label: "OpenCode" },
];

export default function McpPanel(props: { project: string; profile?: string; close: () => void }) {
  const [servers, setServers] = createSignal<Server[]>();
  const [tools, setTools] = createSignal<Record<string, string[]>>({});
  const [source, setSource] = createSignal<Source>(sources.find(item => item.value === props.profile)?.value ?? "claude-code");
  const [file, setFile] = createSignal("");
  const [preview, setPreview] = createSignal<Preview>();
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [notice, setNotice] = createSignal("");

  const request = <T,>(data: object) => invoke<T>("mcp_data", { project: props.project || null, request: data });
  async function refresh() { setServers((await request<{ servers: Server[] }>({ action: "list" })).servers); }
  async function act(work: () => Promise<void>) {
    if (busy()) return;
    setBusy(true); setError(""); setNotice("");
    try { await work(); } catch (err) { setError(String(err)); }
    finally { setBusy(false); }
  }
  onMount(() => void act(refresh));

  return <Page id="mcp-heading" class="mcp-page" eyebrow="INTEGRATIONS" title="MCP servers" back={props.close}>
    <Show when={error()}><p class="issue" role="alert">{error()}</p></Show>
    <Show when={notice()}><p role="status">{notice()}</p></Show>
    <Group title="Servers">
      <Show when={servers()} fallback={<Setting name={busy() ? "Loading servers…" : "Server list unavailable"} />}>{list =>
        <For each={list()} fallback={<Setting name="No MCP servers yet" hint="Import a configuration below. Nothing starts until you test it." />}>{server => <>
          <Setting name={server.name} hint={server.remote ? "Remote HTTP" : "Local command"}>
            <button disabled={busy()} onClick={() => void act(async () => {
              const result = await request<{ tools: string[] }>({ action: "test", name: server.name });
              setTools(current => ({ ...current, [server.name]: result.tools }));
              setNotice(`Connected to ${server.name}. Found ${result.tools.length} tools.`);
            })}>Test connection</button>
          </Setting>
          <Setting name="Honor read-only hints" hint={`Trust the tools ${server.name} marks as read-only.`}>
            <Toggle label={`Honor ${server.name}'s read-only hints`} on={server.trusted} disabled={busy()} set={trusted => void act(async () => { await request({ action: "trust", name: server.name, trusted }); await refresh(); })} />
          </Setting>
          <For each={[...new Set([...(Object.hasOwn(tools(), server.name) ? tools()[server.name] : []), ...server.disabled])]}>{tool =>
            <Setting name={<code>{tool}</code>} hint={`Tool from ${server.name}`}>
              <Toggle label={`Use ${tool}`} on={!server.disabled.includes(tool)} disabled={busy()} set={enabled => void act(async () => { await request({ action: "tool", name: server.name, tool, enabled }); await refresh(); })} />
            </Setting>
          }</For>
        </>}</For>
      }</Show>
    </Group>
    <p class="hint mcp-note">Only test servers you recognize. A test starts a local command or connects to a remote endpoint and lists its tools.</p>
    <Group title="Import">
      <Setting name="Import a configuration" hint="Review commands, arguments and destinations before adding them. Keys in environment variables and headers, OAuth settings and trust are not imported.">
        <Select<Source> label="Configuration format" value={source()} options={sources} disabled={busy()}
          onChange={value => { setSource(value); setFile(""); setPreview(undefined); }} />
        <button disabled={busy()} onClick={() => void act(async () => {
          const { open } = await import("@tauri-apps/plugin-dialog");
          const picked = await open({ multiple: false, filters: [{ name: "MCP configuration", extensions: ["json", "toml"] }] });
          if (typeof picked !== "string") return;
          setFile(picked); setPreview(undefined);
          setPreview(await request<Preview>({ action: "import", source: source(), file: picked }));
        })}>Choose file…</button>
      </Setting>
      <Show when={preview()}>{review => <>
        <For each={Object.entries(review().servers)} fallback={<Setting name="No supported definitions found" />}>{([name, def]) =>
          <Setting name={name} hint={<code>{def.url ?? JSON.stringify([def.command, ...(def.args ?? [])])}</code>} />
        }</For>
        <Show when={review().skipped.length}><Setting name="Skipped" hint={review().skipped.join(", ")} /></Show>
        <Setting name="Add these servers" hint="No server is started.">
          <button class="primary" disabled={busy() || !Object.keys(review().servers).length} onClick={() => void act(async () => {
            const result = await request<{ imported: number }>({ action: "import", source: source(), file: file(), digest: review().digest });
            setPreview(undefined); await refresh();
            setNotice(`Imported ${result.imported} server definitions. No server was started.`);
          })}>Import</button>
        </Setting>
      </>}</Show>
    </Group>
  </Page>;
}
