import { invoke } from "@tauri-apps/api/core";
import { For, Show, createSignal, onMount } from "solid-js";
import { Select } from "./select";
import "./network.css";
import "./mcp.css";

type Server = { name: string; remote: boolean; trusted: boolean; disabled: string[] };
type Source = "claude-code" | "cursor" | "codex" | "open-code";
type Preview = { digest: string; servers: Record<string, { command?: string; args?: string[]; url?: string }>; skipped: string[] };
const sources: { value: Source; label: string }[] = [
  { value: "claude-code", label: "Claude Code" }, { value: "cursor", label: "Cursor" },
  { value: "codex", label: "Codex" }, { value: "open-code", label: "OpenCode" },
];

export default function McpPanel(props: { project: string; profile?: string; close: () => void }) {
  let dialog!: HTMLDialogElement;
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
  onMount(() => { dialog.showModal(); void act(refresh); });

  return <dialog class="workspace-dialog mcp-dialog" ref={dialog} onClose={props.close} aria-labelledby="mcp-heading">
    <header><div><span class="eyebrow">INTEGRATIONS</span><h2 id="mcp-heading">MCP servers</h2></div><button onClick={() => dialog.close()}>Close</button></header>
    <p class="hint">Only test servers you recognize. A test starts a local command or connects to a remote endpoint and lists its tools.</p>
    <Show when={error()}><p class="issue" role="alert">{error()}</p></Show>
    <Show when={notice()}><p role="status">{notice()}</p></Show>
    <Show when={servers()} fallback={<p class="hint">{busy() ? "Loading servers…" : "Server list unavailable."}</p>}>{list =>
      <For each={list()} fallback={<p class="hint">No MCP servers configured.</p>}>{server =>
        <section class="mcp-server">
          <div class="mcp-row"><div><h3>{server.name}</h3><span class="hint">{server.remote ? "Remote HTTP" : "Local command"}</span></div>
            <button disabled={busy()} onClick={() => void act(async () => {
              const result = await request<{ tools: string[] }>({ action: "test", name: server.name });
              setTools(current => ({ ...current, [server.name]: result.tools }));
              setNotice(`Connected to ${server.name}. Found ${result.tools.length} tools.`);
            })}>Test connection</button>
          </div>
          <label><input type="checkbox" disabled={busy()} checked={server.trusted} onChange={event => {
            const trusted = event.currentTarget.checked;
            event.currentTarget.checked = server.trusted;
            void act(async () => { await request({ action: "trust", name: server.name, trusted }); await refresh(); });
          }} /> Honor this server’s read-only hints</label>
          <For each={[...new Set([...(Object.hasOwn(tools(), server.name) ? tools()[server.name] : []), ...server.disabled])]}>{tool =>
            <label class="mcp-tool"><input type="checkbox" disabled={busy()} checked={!server.disabled.includes(tool)} onChange={event => {
              const enabled = event.currentTarget.checked;
              event.currentTarget.checked = !server.disabled.includes(tool);
              void act(async () => { await request({ action: "tool", name: server.name, tool, enabled }); await refresh(); });
            }} /> <code>{tool}</code></label>
          }</For>
        </section>
      }</For>
    }</Show>
    <section>
      <h3>Import MCP configuration</h3>
      <p class="hint">Review the commands, arguments and destinations before adding them. Credentials in environment variables and headers, OAuth settings, and trust are not imported.</p>
      <div class="mcp-row">
        <Select<Source> label="Configuration format" value={source()} options={sources} disabled={busy()}
          onChange={value => { setSource(value); setFile(""); setPreview(undefined); }} />
        <button disabled={busy()} onClick={() => void act(async () => {
          const { open } = await import("@tauri-apps/plugin-dialog");
          const picked = await open({ multiple: false, filters: [{ name: "MCP configuration", extensions: ["json", "toml"] }] });
          if (typeof picked !== "string") return;
          setFile(picked); setPreview(undefined);
          setPreview(await request<Preview>({ action: "import", source: source(), file: picked }));
        })}>Choose config…</button>
      </div>
      <Show when={preview()}>{review => <>
        <For each={Object.entries(review().servers)} fallback={<p class="hint">No supported definitions found.</p>}>{([name, def]) =>
          <div class="mcp-definition"><strong>{name}</strong><code>{def.url ?? JSON.stringify([def.command, ...(def.args ?? [])])}</code></div>
        }</For>
        <Show when={review().skipped.length}><p class="hint">Skipped: {review().skipped.join(", ")}</p></Show>
        <button disabled={busy() || !Object.keys(review().servers).length} onClick={() => void act(async () => {
          const result = await request<{ imported: number }>({ action: "import", source: source(), file: file(), digest: review().digest });
          setPreview(undefined); await refresh();
          setNotice(`Imported ${result.imported} server definitions. No server was started.`);
        })}>Import reviewed servers</button>
      </>}</Show>
    </section>
  </dialog>;
}
