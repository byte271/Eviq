import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { For, Show, createEffect, createSignal, on, onCleanup, onMount } from "solid-js";
import Page from "./page";
import { Portal } from "solid-js/web";

type App = { pid: number; name: string; window: string; exe: string };

/** Lets Eviq work in one real app. The picker is a page; the active notice stays in view until access stops. */
export default function HostAccess(props: { project: string; session: string; busy: boolean; open: boolean; show: (open: boolean) => void; mount?: HTMLElement }) {
  const open = () => props.open;
  const setOpen = (value: boolean) => props.show(value);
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
      setLabel(app.window && app.window !== app.name ? `${app.name}, ${app.window}` : app.name);
      setOpen(false);
    } catch (error) {
      if (mounted) setIssue(String(error));
    } finally {
      if (mounted) setPending(false);
    }
  }

  createEffect(on(open, shown => { if (shown) void list(); }));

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
    <Show when={label()}>{app => <div class="host-access host-access-active" role="status">
      <div><strong>Eviq can work in this app</strong><span title={app()}>{app()}</span></div>
      <button class="primary" onClick={() => void revoke().catch(error => setIssue(String(error)))}>Stop</button>
      <Show when={issue()}><span role="alert">{issue()}</span></Show>
    </div>}</Show>
    <Show when={open() && props.mount}><Portal mount={props.mount}><Page id="host-heading" eyebrow="COMPUTER USE" title="Work in my apps" back={() => setOpen(false)} locked={pending()}>
      <p class="dim">Choose one app. Eviq works in it in the background and asks before each action. Your pointer and keyboard stay yours, and access ends with this chat.</p>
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
    </Page></Portal></Show>
  </>;
}
