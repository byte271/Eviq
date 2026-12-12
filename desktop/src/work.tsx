import { For, Show, createEffect, createSignal, createUniqueId, onCleanup } from "solid-js";
import { Icon, type IconName } from "./icons";
import { StepCard, target, type Step } from "./step";

/** One thing Eviq did between two replies: a stretch of reasoning, or a tool call. */
export type Work = { kind: "thought"; text: string; at: number; end?: number } | { kind: "step"; step: Step };

const explore = new Set(["read", "search", "grep", "glob", "list", "find", "recall", "symbols"]);
const online = new Set(["fetch", "web", "web_search"]);
const change = new Set(["edit", "write", "patch"]);
const kind = (tool: string) => explore.has(tool) ? "explore" : online.has(tool) ? "web" : change.has(tool) ? "edit" : tool === "shell" || tool === "bash" ? "run" : "other";
const count = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;
export const span = (ms: number) => ms < 60_000 ? `${Math.max(1, Math.round(ms / 1000))}s` : `${Math.floor(ms / 60_000)}m ${Math.round(ms % 60_000 / 1000)}s`;

/** What the folded row says while work is under way. */
export function doing(items: Work[]): string {
  const last = items.at(-1);
  if (!last || last.kind === "thought") return "Thinking";
  if (last.step.content !== undefined) return "Working";
  return { explore: "Exploring", web: "Searching the web", edit: "Editing", run: "Running a command", other: "Working" }[kind(last.step.tool)];
}

/** What the folded row says once the work is over. Edited files and a lone command are named, since they are what you check. */
export function summary(items: Work[]): string {
  const steps = items.flatMap(item => item.kind === "step" ? [item.step] : []);
  const of = (name: string) => steps.filter(step => kind(step.tool) === name);
  const edited = [...new Set(of("edit").map(step => target(step).split(/\s/)[0].split("/").pop() ?? ""))].filter(Boolean);
  const runs = of("run"), web = of("web").length, reads = of("explore").filter(step => step.tool === "read").length, looks = of("explore").length - reads;
  const short = (text: string) => text.length > 48 ? `${text.slice(0, 47)}…` : text;
  const parts = [
    reads && `read ${count(reads, "file")}`,
    looks && `searched ${count(looks, "time")}`,
    web && (web === 1 ? "searched the web" : `searched the web ${web} times`),
    edited.length && (edited.length <= 2 ? `edited ${edited.join(", ")}` : `edited ${count(edited.length, "file")}`),
    runs.length && (runs.length === 1 ? `ran ${short(target(runs[0]))}` : `ran ${count(runs.length, "command")}`),
    of("other").length && `used ${count(of("other").length, "tool")}`,
  ].filter(Boolean) as string[];
  const text = parts.join(", ");
  return text ? text[0].toUpperCase() + text.slice(1) : "Thought it through";
}

/** The icon of a folded row: what most of its work was. */
function markOf(items: Work[]): IconName {
  const steps = items.flatMap(item => item.kind === "step" ? [item.step] : []);
  if (steps.some(step => kind(step.tool) === "edit")) return "pencil";
  if (steps.some(step => kind(step.tool) === "run")) return "terminal";
  if (steps.some(step => kind(step.tool) === "web")) return "globe";
  return steps.length ? "search" : "spark";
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
  const timed = () => { const first = props.items[0]; return !!(first?.kind === "thought" ? first.at : first?.step.at); };
  const finish = () => { const last = props.items.at(-1); return last ? last.kind === "thought" ? last.end ?? now() : last.step.end ?? now() : now(); };
  const failed = () => props.items.filter(item => item.kind === "step" && item.step.error).length;
  const current = () => { const last = props.items.at(-1); return last?.kind === "step" && last.step.content === undefined ? last.step.title : ""; };
  const thinking = () => { const last = props.items.at(-1); return props.live && last?.kind === "thought" ? last : undefined; };
  return <section class="work" classList={{ open: open(), live: props.live }}>
    <button class="work-head" type="button" aria-expanded={open()} aria-controls={body} onClick={() => setOpen(value => !value)}>
      <span class="work-mark"><Icon name={markOf(props.items)} /></span>
      <Show when={props.live} fallback={<><span class="work-label">{summary(props.items)}</span><Show when={failed()}><span class="work-failed">{failed()} failed</span></Show></>}>
        <span class="work-label shimmer">{doing(props.items)}</span>
        <span class="work-now">{current()}</span>
      </Show>
      <Show when={props.live || timed()}><span class="work-time">{span((props.live ? now() : finish()) - start())}</span></Show>
      <span class="work-fold"><Icon name="chevron" /></span>
    </button>
    <Show when={!open() && thinking()}>{thought => <Thought text={thought().text} live ms={0} />}</Show>
    <div class="work-body" id={body} inert={!open()}><div>
      <For each={props.items}>{item => item.kind === "thought"
        ? <Thought text={item.text} live={props.live && item === props.items.at(-1)} ms={(item.end ?? now()) - item.at} />
        : <StepCard step={item.step} />}</For>
    </div></div>
  </section>;
}
