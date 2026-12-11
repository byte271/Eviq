import { invoke } from "@tauri-apps/api/core";
import { For, Show, createSignal, onCleanup, onMount } from "solid-js";
import { Select } from "./select";
import "./network.css";

type Rule = "allow" | "deny";
type Policy = {
  offline: boolean;
  domains: Record<string, Rule>;
  upstream: { kind: "http" | "socks5"; address: string } | null;
};
type Connection = {
  id: string; time_ms: number; host: string; ip: string | null; port: number;
  bytes_up: number; bytes_down: number; verdict: string;
  origin: { tool: string; session: string | null; command: string | null };
};
type Network = { supported: false } | { supported: true; policy: Policy; connections: Connection[] };

export default function NetworkPanel(props: { close: () => void }) {
  let dialog!: HTMLDialogElement;
  const [data, setData] = createSignal<Network>();
  const [domain, setDomain] = createSignal("");
  const [rule, setRule] = createSignal<Rule>("deny");
  const [kind, setKind] = createSignal<"" | "http" | "socks5">("");
  const [address, setAddress] = createSignal("");
  const [error, setError] = createSignal("");
  const [writing, setWriting] = createSignal(false);
  let active = true;
  let pending = false;

  const supported = () => { const current = data(); return current?.supported ? current : undefined; };
  async function refresh(policy?: Policy) {
    if (policy) setWriting(true);
    pending = true;
    try {
      const next = await invoke<Network>("network_data", { policy });
      if (!active) return;
      if (!data() || policy) {
        setKind(next.supported ? next.policy.upstream?.kind ?? "" : "");
        setAddress(next.supported ? next.policy.upstream?.address ?? "" : "");
      }
      setData(next);
      setError("");
    } catch (err) { if (active) setError(String(err)); }
    finally { pending = false; if (active) setWriting(false); }
  }
  onMount(() => {
    dialog.showModal();
    void refresh();
    const timer = window.setInterval(() => { if (!pending) void refresh(); }, 1500);
    onCleanup(() => { active = false; window.clearInterval(timer); });
  });
  function update(change: (policy: Policy) => Policy) {
    const current = supported();
    if (current && !writing()) void refresh(change(current.policy));
  }
  return <dialog class="workspace-dialog" ref={dialog} onClose={props.close} aria-labelledby="network-heading">
    <header><div><span class="eyebrow">TOOL EGRESS</span><h2 id="network-heading">Network manager</h2></div><button onClick={() => dialog.close()}>Close</button></header>
    <Show when={error()}><p class="issue" role="alert">{error()}</p></Show>
    <Show when={data()?.supported === false}><p class="hint">Managed networking and the offline guarantee are not available on this platform.</p></Show>
    <Show when={supported()}>{current => <>
      <section class="network-mode">
        <div><strong>{current().policy.offline ? "Offline for managed tools" : "Managed connections enabled"}</strong>
          <p class="hint">Offline blocks new proxy connections. Existing tunnels may finish. Model providers and unrestricted processes are not covered.</p></div>
        <button role="switch" aria-label="Offline for managed tools" aria-checked={current().policy.offline} disabled={writing()}
          class="network-switch" onClick={() => update(policy => ({ ...policy, offline: !policy.offline }))}>
          <span class="switch-track" aria-hidden="true" /><span aria-hidden="true">{current().policy.offline ? "On" : "Off"}</span>
        </button>
      </section>
      <div class="network-policy">
        <section><h3>Domain rules</h3><p class="hint">Use an exact host or *.example.com for subdomains.</p>
          <form onSubmit={event => { event.preventDefault(); update(policy => ({ ...policy, domains: { ...policy.domains, [domain().trim()]: rule() } })); }}>
            <input aria-label="Domain" value={domain()} onInput={e => setDomain(e.currentTarget.value)} placeholder="example.com" required />
            <Select<Rule> label="Rule action" value={rule()} onChange={setRule} disabled={writing()}
              options={[{ value: "deny", label: "Deny" }, { value: "allow", label: "Allow" }]} />
            <button disabled={writing()}>Save rule</button>
          </form>
          <For each={Object.entries(current().policy.domains)}>{([host, action]) =>
            <div class="network-rule"><code>{host}</code><span>{action}</span><button aria-label={`Remove rule for ${host}`} disabled={writing()} onClick={() => update(policy => {
              const domains = { ...policy.domains }; delete domains[host]; return { ...policy, domains };
            })}>Remove</button></div>
          }</For>
        </section>
        <section><h3>Upstream proxy</h3><p class="hint">If an upstream is set and cannot connect, Eviq blocks the connection instead of going direct.</p>
          <form onSubmit={event => { event.preventDefault(); const selected = kind(); update(policy => ({ ...policy, upstream: selected ? { kind: selected, address: address().trim() } : null })); }}>
            <Select<ReturnType<typeof kind>> label="Upstream protocol" value={kind()} onChange={setKind} disabled={writing()}
              options={[{ value: "", label: "No upstream" }, { value: "http", label: "HTTP CONNECT" }, { value: "socks5", label: "SOCKS5" }]} />
            <Show when={kind()}><input aria-label="Upstream address" placeholder="127.0.0.1:1080" value={address()} onInput={e => setAddress(e.currentTarget.value)} required /></Show>
            <button disabled={writing()}>Save upstream</button>
          </form>
        </section>
      </div>
      <section><h3>Recent connections <span class="network-live">LIVE</span></h3>
        <For each={current().connections} fallback={<p class="hint">No managed connections recorded yet.</p>}>{entry =>
          <article class="connection-row">
            <div><strong>{entry.host}:{entry.port}</strong><span class="hint"> {entry.ip ?? "Not resolved"}</span></div>
            <span classList={{ "connection-verdict": true, "connection-allowed": entry.verdict === "allowed" }}>{entry.verdict.replaceAll("_", " ")}</span>
            <small title={entry.origin.command ?? undefined}>{entry.origin.tool} · {entry.origin.session ?? "No session"} · {new Date(entry.time_ms).toLocaleTimeString()}</small>
            <small>↑ {entry.bytes_up.toLocaleString()} B · ↓ {entry.bytes_down.toLocaleString()} B</small>
          </article>
        }</For>
      </section>
    </>}</Show>
  </dialog>;
}
