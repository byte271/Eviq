import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { For, Show, createSignal, onCleanup, onMount } from "solid-js";

type App = { pid: number; name: string; window: string; exe: string };

export default function HostAccess(props: { project: string; session: string; busy: boolean }) {
  const [open, setOpen] = createSignal(false);
  const [label, setLabel] = createSignal<string>();
  const [apps, setApps] = createSignal<App[]>();
  const [pending, setPending] = createSignal(false);
  const [issue, setIssue] = createSignal("");
  const scope = { project: props.project, session: props.session };
  let mounted = true;

  async function revoke() {
    await invoke("host_desktop", scope);
    setLabel(undefined);
  }

  async function list() {
    setIssue("");
    setApps(undefined);
    try {
      const found = await invoke<App[]>("host_apps");
      if (mounted) setApps(found);
    } catch (error) {
      if (mounted) { setApps([]); setIssue(String(error)); }
    }
  }

  async function grant(app: App) {
    setPending(true);
    setIssue("");
    try {
      await invoke<string>("host_desktop", { ...scope, pid: app.pid });
      if (!mounted) { await revoke(); return; }
      setLabel(`${app.name} · ${app.window}`);
      setOpen(false);
    } catch (error) {
      if (mounted) setIssue(String(error));
    } finally {
      if (mounted) setPending(false);
    }
  }

  onMount(() => {
    let detach: (() => void) | undefined;
    void listen("host-desktop-stopped", () => setLabel(undefined)).then(unlisten => {
      if (mounted) detach = unlisten;
      else unlisten();
    }).catch(() => {});
    onCleanup(() => {
      mounted = false;
      detach?.();
      if (label()) void revoke().catch(() => {});
    });
  });

  return <>
    <button class="quiet" disabled={props.busy || !!label()} aria-expanded={open()}
      onClick={() => { const next = !open(); setOpen(next); if (next) void list(); }}>Work in my apps</button>
    <Show when={label()}>{app => <div class="host-access host-access-active" role="status">
      <div><strong>Eviq can work in this app</strong><span title={app()}>{app()}</span></div>
      <button class="primary" onClick={() => void revoke().catch(error => setIssue(String(error)))}>Stop</button>
      <Show when={issue()}><span role="alert">{issue()}</span></Show>
    </div>}</Show>
    <Show when={open()}><div class="host-access host-pick">
      <div><strong>Choose an app</strong><span>Eviq works in it in the background and asks before each action. Your pointer and keyboard stay yours.</span></div>
      <Show when={apps()} fallback={<p class="dim">Looking for open apps…</p>}>
        <Show when={apps()!.length} fallback={<Show when={!issue()}><p class="dim">No open app offers accessibility controls. Open the app first, then look again.</p></Show>}>
          <ul class="host-apps">
            <For each={apps()}>{app => <li>
              <button type="button" disabled={props.busy || pending()} title={app.exe} onClick={() => void grant(app)}>
                <strong>{app.name}</strong><span>{app.window}</span>
              </button>
            </li>}</For>
          </ul>
        </Show>
      </Show>
      <div class="host-pick-foot">
        <button type="button" class="quiet" onClick={() => void list()}>Look again</button>
        <Show when={issue()}><span role="alert">{issue()}</span></Show>
      </div>
    </div></Show>
  </>;
}
