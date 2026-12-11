import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Show, createSignal, onCleanup, onMount } from "solid-js";

export default function HostAccess(props: { project: string; session: string; busy: boolean }) {
  const [open, setOpen] = createSignal(false);
  const [label, setLabel] = createSignal<string>();
  const [pid, setPid] = createSignal("");
  const [pending, setPending] = createSignal(false);
  const [issue, setIssue] = createSignal("");
  const scope = { project: props.project, session: props.session };
  let mounted = true;

  async function revoke() {
    await invoke("host_desktop", scope);
    setLabel(undefined);
  }

  async function grant() {
    setPending(true);
    setIssue("");
    try {
      const app = await invoke<string>("host_desktop", { ...scope, pid: Number(pid()) });
      if (!mounted) { await revoke(); return; }
      setLabel(app);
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
    <button class="quiet" disabled={props.busy || !!label()} aria-expanded={open()} onClick={() => setOpen(v => !v)}>Real app access</button>
    <Show when={label()}>{app => <div class="host-access host-access-active" role="status">
      <div><strong>Real desktop access active</strong><span title={app()}>{app()}</span></div>
      <button class="primary" onClick={() => void revoke().catch(error => setIssue(String(error)))}>Stop real access</button>
      <Show when={issue()}><span role="alert">{issue()}</span></Show>
    </div>}</Show>
    <Show when={open()}><form class="host-access" onSubmit={event => { event.preventDefault(); void grant(); }}>
      <div><strong>Allow a running app</strong><span>Only this chat can request actions in the app. Eviq won’t move your pointer.</span></div>
      <label>App process ID<input required inputmode="numeric" pattern="[1-9][0-9]{0,9}" maxlength={10}
        value={pid()} onInput={event => setPid(event.currentTarget.value)} /></label>
      <button type="submit" disabled={props.busy || pending()}>Review permission</button>
      <Show when={issue()}><span role="alert">{issue()}</span></Show>
    </form></Show>
  </>;
}
