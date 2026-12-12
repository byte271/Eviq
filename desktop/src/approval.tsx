import { For, Show } from "solid-js";
import "./approval.css";

export type ApprovalDecision = "deny" | "once" | "session";
export type Approval = {
  id: number;
  title: string;
  description: string;
  command: string;
  reason?: string | null;
  risk: "Low" | "Medium" | "High" | "Critical";
  risk_detail: string;
  files: { path: string; full_path: string }[];
  network: string;
  preview: string[] | null;
  remember: boolean;
};

export function ApprovalCard(props: { card: Approval; decide: (decision: ApprovalDecision) => void }) {
  return <article class="approval">
    <div class="approval-header">
      <span class="eyebrow">APPROVAL REQUIRED</span>
      <span class={`risk risk-${props.card.risk.toLowerCase()}`}>{props.card.risk} risk</span>
    </div>
    <h3>{props.card.title}</h3>
    <Show when={props.card.command}><pre>{props.card.command}</pre></Show>
    <dl>
      <dt>Description</dt><dd>{props.card.description}</dd>
      <Show when={props.card.reason}><dt>Reason</dt><dd>{props.card.reason}</dd></Show>
      <dt>Risk</dt><dd>{props.card.risk_detail}</dd>
      <Show when={props.card.files.length}><dt>Files</dt><dd><For each={props.card.files}>{file =>
        <code class="approval-path" title={file.full_path}>{file.path}</code>
      }</For></dd></Show>
      <dt>Network</dt><dd>{props.card.network}</dd>
    </dl>
    <Show when={props.card.preview?.length}>
      <pre class="diff approval-diff" aria-label="Proposed edit preview"><For each={props.card.preview}>{line =>
        <span classList={{ added: line.startsWith("+"), removed: line.startsWith("-") }}>{line}{"\n"}</span>
      }</For></pre>
    </Show>
    <div class="actions">
      <button onClick={() => props.decide("deny")}>Deny</button>
      <Show when={props.card.remember}><button onClick={() => props.decide("session")}>Always allow for this session</button></Show>
      <button class="primary" onClick={() => props.decide("once")}>Allow once</button>
    </div>
  </article>;
}
