import { invoke } from "@tauri-apps/api/core";
import { createSignal } from "solid-js";
import "./live.css";

export type Captcha = {
  id: number;
  png: string;
  width: number;
  height: number;
  host: string;
  timeout: number;
};

export default function CaptchaLive(props: { challenge: Captcha }) {
  const [sending, setSending] = createSignal(false);
  const [issue, setIssue] = createSignal("");
  async function send(control: { action: string; x?: number; y?: number; key?: string }) {
    if (sending()) return;
    setSending(true);
    try {
      await invoke("captcha_input", { id: props.challenge.id, control });
      setIssue("");
    } catch (error) { setIssue(String(error)); }
    finally { setSending(false); }
  }
  return <section class="page live-page" aria-labelledby="captcha-heading">
    <header class="page-head"><div><span class="eyebrow">LIVE BROWSER</span><h2 id="captcha-heading">Human verification</h2></div></header>
    <p class="live-status" role="status">
      Eviq has paused on {props.challenge.host || "this page"}. Solve the challenge here within {props.challenge.timeout} seconds.
    </p>
    <button class="live-preview live-input" aria-label="Isolated browser input. Focus to type; Escape releases focus."
      onClick={event => {
        if (!event.detail) return;
        const r = event.currentTarget.getBoundingClientRect();
        if (r.width && r.height) void send({
          action: "click",
          x: (event.clientX - r.left) * props.challenge.width / r.width,
          y: (event.clientY - r.top) * props.challenge.height / r.height,
        });
      }} onKeyDown={event => {
        if (event.key === "Escape") { event.currentTarget.blur(); return; }
        if (event.ctrlKey || event.altKey || event.metaKey || event.key === "Shift") return;
        event.preventDefault();
        void send({ action: "key", key: event.key });
      }}>
      <img draggable={false} alt="Live view of the isolated browser challenge" src={`data:image/png;base64,${props.challenge.png}`} />
    </button>
    <div class="live-actions">
      <button disabled={sending()} onClick={() => void send({ action: "refresh" })}>Refresh preview</button>
      <button disabled={sending()} onClick={() => void send({ action: "skip" })}>Skip this source</button>
    </div>
    <p class="hint">Only your input goes to the challenge. Eviq resumes after the page clears.</p>
    {issue() && <p class="issue" role="alert">{issue()}</p>}
  </section>;
}
