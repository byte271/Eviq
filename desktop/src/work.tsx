import { For, Show, createEffect, createSignal, createUniqueId, onCleanup } from "solid-js";
import { Icon } from "./icons";
import { StepCard, type Step } from "./step";

/** One thing Eviq did between two replies: a stretch of reasoning, or a tool call. */
export type Work = { kind: "thought"; text: string; at: number; end?: number } | { kind: "step"; step: Step };

const explore = new Set(["read", "search", "grep", "glob", "list", "find", "recall", "fetch", "web", "symbols"]);
const change = new Set(["edit", "write", "patch"]);
const kind = (tool: string) => explore.has(tool) ? "explore" : change.has(tool) ? "edit" : tool === "shell" || tool === "bash" ? "run" : "other";
const count = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
const span = (ms: number) => ms < 60_000 ? `${Math.max(1, Math.round(ms / 1000))}s` : `${Math.floor(ms / 60_000)}m ${Math.round(ms % 60_000 / 1000)}s`;

/** What the folded row says while work is under way. */
export function doing(items: Work[]): string {
  const last = items.at(-1);
  if (!last || last.kind === "thought") return "Thinking";
  if (last.step.content !== undefined) return "Working";
  return { explore: "Exploring", edit: "Editing", run: "Running a command", other: "Working" }[kind(last.step.tool)];
}

/** What the folded row says once the work is over, e.g. "Read 3 files, edited 2, ran 1 command". */
export function summary(items: Work[]): string {
  const steps = items.flatMap(item => item.kind === "step" ? [item.step] : []);
  const of = (name: string) => steps.filter(step => kind(step.tool) === name).length;
  const parts = [
    of("explore") && `explored ${count(of("explore"), "time")}`,
    of("edit") && `made ${count(of("edit"), "edit")}`,
    of("run") && `ran ${count(of("run"), "command")}`,
    of("other") && `used ${count(of("other"), "tool")}`,
  ].filter(Boolean) as string[];
  const text = parts.join(", ");
  return text ? text[0].toUpperCase() + text.slice(1) : "Thought it through";
}

function Thought(props: { text: string; live: boolean; ms: number }) {
  let box: HTMLPreElement | undefined;
  // New reasoning scrolls inside its own box; the conversation does not move.
  createEffect(() => { void props.text; if (props.live && box) box.scrollTop = box.scrollHeight; });
  return <div class="thought" classList={{ live: props.live }}>
    <span class="thought-label">{props.live ? "Thinking" : `Thought for ${span(props.ms)}`}</span>
    <pre ref={box} tabindex={0}>{props.text}</pre>
  </div>;
}

/** Everything Eviq did between two replies, folded into one row. Opening it shows each step and thought. */
export function WorkGroup(props: { items: Work[]; live: boolean }) {
  const [open, setOpen] = createSignal(false);
  const [now, setNow] = createSignal(Date.now());
  const body = createUniqueId();
  createEffect(() => {
    if (!props.live) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    onCleanup(() => clearInterval(timer));
  });
  const start = () => { const first = props.items[0]; return first ? first.kind === "thought" ? first.at : first.step.at ?? now() : now(); };
  /** Steps of a reopened session carry no clock, so no duration is shown for them. */
  const timed = () => { const first = props.items[0]; return first?.kind === "thought" || first?.step.at !== undefined; };
  const finish = () => { const last = props.items.at(-1); return last ? last.kind === "thought" ? last.end ?? now() : last.step.end ?? now() : now(); };
  const failed = () => props.items.filter(item => item.kind === "step" && item.step.error).length;
  const current = () => { const last = props.items.at(-1); return last?.kind === "step" && last.step.content === undefined ? last.step.title : ""; };
  const thinking = () => { const last = props.items.at(-1); return props.live && last?.kind === "thought" ? last : undefined; };
  return <section class="work" classList={{ open: open(), live: props.live }}>
    <button class="work-head" type="button" aria-expanded={open()} aria-controls={body} onClick={() => setOpen(value => !value)}>
      <Icon name="caret" />
      <Show when={props.live} fallback={<><span class="work-label">{summary(props.items)}</span><Show when={failed()}><span class="work-failed">{failed()} failed</span></Show></>}>
        <span class="work-label shimmer">{doing(props.items)}</span>
        <span class="work-now">{current()}</span>
      </Show>
      <Show when={props.live || timed()}><span class="work-time">{span((props.live ? now() : finish()) - start())}</span></Show>
    </button>
    <Show when={!open() && thinking()}>{thought => <Thought text={thought().text} live ms={0} />}</Show>
    <div class="work-body" id={body} inert={!open()}><div>
      <For each={props.items}>{item => item.kind === "thought"
        ? <Thought text={item.text} live={props.live && item === props.items.at(-1)} ms={(item.end ?? now()) - item.at} />
        : <StepCard step={item.step} />}</For>
    </div></div>
  </section>;
}
