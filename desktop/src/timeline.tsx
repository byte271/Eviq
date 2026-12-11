import { invoke } from "@tauri-apps/api/core";
import { For, Show, createSignal, onMount } from "solid-js";
import "./network.css";

export type Action = {
  kind: "wait" | "run" | "view" | "search" | "install" | "tool" | "model";
  name: string;
  time_ms: number;
  duration_ms: number;
  result: string;
  pictures?: string[];
};

export default function Timeline(props: { actions: Action[]; project: string; session?: string; busy: boolean; close: () => void }) {
  let dialog!: HTMLDialogElement;
  const [message, setMessage] = createSignal("");
  const [saving, setSaving] = createSignal(false);
  onMount(() => dialog.showModal());

  async function exportTimeline() {
    const session = props.session;
    if (!session || props.busy || saving()) return;
    setSaving(true);
    setMessage("");
    try {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const path = await save({ title: "Export action timeline", defaultPath: `eviq-${session}-timeline.jsonl`, filters: [{ name: "JSON Lines", extensions: ["jsonl"] }] });
      if (!path) return;
      await invoke("session_data", { project: props.project, session, exportTimeline: path });
      setMessage("Timeline exported.");
    } catch (err) { setMessage(String(err)); }
    finally { setSaving(false); }
  }

  return <dialog class="workspace-dialog" ref={dialog} onClose={props.close} aria-labelledby="timeline-heading">
    <header><div><span class="eyebrow">SESSION ACTIVITY</span><h2 id="timeline-heading">Action timeline</h2></div><button onClick={() => dialog.close()}>Close</button></header>
    <p class="hint" role="status">{props.busy ? "Live · actions appear as they finish" : `${props.actions.length} recorded actions`}</p>
    <section aria-label="Recorded actions">
      <For each={props.actions.slice().reverse()} fallback={<p class="hint">No recorded actions yet. (･ω･)</p>}>{action =>
        <div class="connection-row">
          <div><span class="network-live">{action.kind}</span> · <strong>{action.name}</strong></div>
          <span>{action.result}</span>
          <small>{new Date(action.time_ms).toLocaleTimeString()}</small>
          <small>{action.duration_ms.toLocaleString()} ms</small>
          <Show when={action.pictures?.length}>
            <details class="timeline-pictures">
              <summary>Picture mode · {action.pictures!.length} {action.pictures!.length === 1 ? "frame" : "frames"}</summary>
              <For each={action.pictures}>{(png, index) =>
                <Show when={/^iVBOR[A-Za-z0-9+/=]+$/.test(png)}>
                  <img loading="lazy" width="640" height="400" src={`data:image/png;base64,${png}`} alt={`Isolated desktop, step ${index() + 1}`} />
                </Show>
              }</For>
            </details>
          </Show>
        </div>
      }</For>
    </section>
    <div class="actions">
      <Show when={message()}><span class="hint" role="status">{message()}</span></Show>
      <button disabled={!props.session || !props.actions.length || props.busy || saving()} onClick={() => void exportTimeline()}>Export JSONL</button>
    </div>
  </dialog>;
}
