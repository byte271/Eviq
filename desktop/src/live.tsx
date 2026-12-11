import { invoke } from "@tauri-apps/api/core";
import { Show, createSignal, onCleanup, onMount } from "solid-js";
import Page from "./page";
import "./live.css";

type Mode = "agent" | "paused" | "manual" | "stopped";
type Control =
  | { action: "start" | "frame" | "pause" | "take_over" | "resume" | "stop" }
  | { action: "click"; x: number; y: number }
  | { action: "key"; key: string };
type View = { mode: Mode; png: string | null };
const labels: Record<Mode, string> = {
  agent: "Eviq has control", paused: "Eviq paused", manual: "You have control", stopped: "Display stopped",
};

export default function LivePanel(props: { project: string; session: string; busy: boolean; close: () => void; tab?: boolean }) {
  const [mode, setMode] = createSignal<Mode>("stopped");
  const [image, setImage] = createSignal("");
  const [issue, setIssue] = createSignal("");
  const [starting, setStarting] = createSignal(false);
  const scope = { project: props.project, session: props.session };
  let mounted = true;
  let poll = false;
  let version = 0;

  async function send(control: Control) {
    const requestVersion = control.action === "frame" ? version : ++version;
    if (control.action === "start") setStarting(true);
    try {
      const next = await invoke<View>("live_desktop", { ...scope, control });
      if (!mounted || requestVersion !== version) return;
      setMode(next.mode);
      if (next.mode === "stopped") setImage("");
      else if (next.png) setImage(next.png);
      setIssue("");
    } catch (error) {
      if (mounted && requestVersion === version) setIssue(String(error));
    } finally {
      if (control.action === "start") {
        if (mounted) setStarting(false);
        else void invoke("live_desktop", { ...scope, control: { action: "stop" } }).catch(() => {});
      }
    }
  }

  onMount(() => {
    const timer = window.setInterval(() => {
      if (mode() !== "stopped" && !poll) {
        poll = true;
        void send({ action: "frame" }).finally(() => { poll = false; });
      }
    }, 300);
    onCleanup(() => {
      mounted = false;
      window.clearInterval(timer);
      if (mode() !== "stopped") void invoke("live_desktop", { ...scope, control: { action: "stop" } }).catch(() => {});
    });
  });

  function click(event: MouseEvent & { currentTarget: HTMLButtonElement }) {
    const { left, top, width, height } = event.currentTarget.getBoundingClientRect();
    if (event.detail === 0 || width <= 0 || height <= 0) return;
    const x = Math.floor((event.clientX - left) * 1280 / width);
    const y = Math.floor((event.clientY - top) * 800 / height);
    if (x >= 0 && x < 1280 && y >= 0 && y < 800) void send({ action: "click", x, y });
  }
  function key(event: KeyboardEvent & { currentTarget: HTMLButtonElement }) {
    if (event.key === "Escape") {
      event.currentTarget.blur();
      return;
    }
    if (event.ctrlKey || event.metaKey || event.altKey || event.key === "Shift" || event.key === "Tab") return;
    event.preventDefault();
    void send({ action: "key", key: event.key });
  }

  const body = () => <>
    <p class="live-status" role="status"><span classList={{ online: mode() !== "stopped" }} />{labels[mode()]}</p>
    <Show when={issue()}><p class="issue" role="alert">{issue()}</p></Show>
    <Show when={image()} fallback={<p class="live-empty">Start an isolated display to see approved Computer Use actions here. No host windows, files, or pointer are shared.</p>}>
      <Show when={mode() === "manual"} fallback={<img class="live-preview" alt="Live view of the isolated display" src={`data:image/png;base64,${image()}`} />}>
        <button class="live-preview live-input" aria-label="Isolated display input. Focus to type; Escape releases focus." onClick={click} onKeyDown={key}>
          <img alt="Isolated display in take-over mode" draggable={false} src={`data:image/png;base64,${image()}`} />
        </button>
      </Show>
    </Show>
    <div class="live-actions">
      <Show when={mode() === "stopped"} fallback={<>
        <Show when={mode() === "agent"} fallback={<button onClick={() => void send({ action: "resume" })}>Hand back to Eviq</button>}>
          <button onClick={() => void send({ action: "pause" })}>Pause Eviq</button>
        </Show>
        <button disabled={mode() === "manual"} onClick={() => void send({ action: "take_over" })}>Take control</button>
        <button class="live-stop" onClick={() => void send({ action: "stop" })}>Stop display</button>
      </>}>
        <button class="primary" disabled={props.busy || starting()} onClick={() => void send({ action: "start" })}>
          {starting() ? "Starting…" : "Start live display"}
        </button>
      </Show>
    </div>
    <p class="hint">{mode() === "manual" ? "Click or type in the preview. Press Escape to leave keyboard control."
      : mode() === "stopped" ? "Starts before the next agent turn. Preview frames aren't saved."
      : "Agent actions still require approval. Pause or take over blocks new actions; Stop ends the display immediately."}</p>
  </>;
  return <Show when={props.tab} fallback={<Page id="live-heading" class="live-page" eyebrow="SANDBOXED DISPLAY" title="Live desktop" back={props.close} locked={starting()}>{body()}</Page>}>
    <div class="live-page">{body()}</div>
  </Show>;
}
