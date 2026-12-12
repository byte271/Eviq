import { For, Show, createSignal, createUniqueId } from "solid-js";
import { Icon, type IconName } from "./icons";
import { outputLines } from "./tool-output";

export type Step = { id: string; tool: string; title: string; content?: string; summary?: string; error?: boolean; at?: number; end?: number; diff?: { path: string; before: string; after: string } };

const verbs: Record<string, string> = {
  read: "Read", edit: "Edited", write: "Wrote", patch: "Patched", shell: "Ran", bash: "Ran", grep: "Searched", search: "Searched",
  glob: "Listed", list: "Listed", find: "Found", fetch: "Fetched", web: "Searched the web", web_search: "Searched the web",
  recall: "Recalled", symbols: "Looked up", check: "Checked",
};
const marks: Record<string, IconName> = {
  read: "file", edit: "pencil", write: "pencil", patch: "pencil", shell: "terminal", bash: "terminal", check: "check",
  grep: "search", search: "search", glob: "search", list: "search", find: "search", symbols: "search",
  fetch: "globe", web: "globe", web_search: "globe",
};

/** The verb a step reads with, e.g. "Read" for `read`; unknown tools keep their name. */
export const verb = (tool: string) => verbs[tool] ?? tool;
/** The small icon in front of a step. */
export const mark = (tool: string): IconName => marks[tool] ?? "spark";
/** What a step acted on, without the tool name its title starts with. */
export const target = (step: Step) => step.title.startsWith(`${step.tool} `) ? step.title.slice(step.tool.length + 1) : step.title;

/** Lines an edit added and removed, counted without a full diff: lines of the new text not matched in the old, and the rest of the old. */
export function changed(diff?: { before: string; after: string }) {
  if (!diff) return undefined;
  const left = new Map<string, number>();
  for (const line of diff.before.split("\n")) left.set(line, (left.get(line) ?? 0) + 1);
  let added = 0;
  for (const line of diff.after.split("\n")) {
    const n = left.get(line) ?? 0;
    if (n) left.set(line, n - 1); else added++;
  }
  let removed = 0;
  for (const n of left.values()) removed += n;
  return added || removed ? { added, removed } : undefined;
}

/** The sites a web search returned, by host, in the order found. No icon is fetched for them: that would tell each site what you searched for. */
export function sites(content?: string): string[] {
  const hosts = [...(content ?? "").matchAll(/https?:\/\/([^\s/)\]>"'`]+)/g)].map(match => match[1].replace(/^www\./, "").toLowerCase());
  return [...new Set(hosts)];
}

/** One tool call as a line of the transcript: "Read src/app.ts". Opening it shows the output. */
export function StepCard(props: { step: Step }) {
  const [open, setOpen] = createSignal(false);
  const body = createUniqueId();
  const running = () => props.step.content === undefined;
  const counts = () => changed(props.step.diff);
  const found = () => props.step.tool === "web_search" ? sites(props.step.content) : [];
  return <section classList={{ step: true, open: open(), failed: props.step.error, running: running() }}>
    <button class="step-head" type="button" aria-expanded={open()} aria-controls={body} onClick={() => setOpen(value => !value)}>
      <span class="step-mark"><Icon name={mark(props.step.tool)} /></span>
      <span class="step-tool" classList={{ shimmer: running() }}>{found().length ? `Searched ${found().length} ${found().length === 1 ? "website" : "websites"}` : verb(props.step.tool)}</span>
      <span class="step-title">{target(props.step)}</span>
      <Show when={counts()}>{n => <span class="step-count"><span class="add">+{n().added}</span> <span class="remove">−{n().removed}</span></span>}</Show>
      <Show when={props.step.error}><span class="step-state">Failed</span></Show>
      <span class="step-fold"><Icon name="caret" /></span>
    </button>
    <Show when={found().length}>
      <div class="sites" aria-label="Sites found">
        <For each={found().slice(0, 7)}>{host => <span class="site" title={host}><span class="site-face" aria-hidden="true">{host.charAt(0)}</span>{host}</span>}</For>
        <Show when={found().length > 7}><span class="site more">{found().length - 7} more</span></Show>
      </div>
    </Show>
    <div class="step-body" id={body} inert={!open()}><div>
      <Show when={props.step.tool === "read" || props.step.tool === "edit"} fallback={<pre>{props.step.content ?? "Running…"}</pre>}>
        <pre class="numbered-output"><For each={outputLines(props.step.tool, props.step.content ?? "Running…")}>{line =>
          line.number
            ? <><span class="output-number" aria-hidden="true">{line.number}</span><code>{line.text || "\n"}</code></>
            : <span class="output-note">{line.text || "\n"}</span>
        }</For></pre>
      </Show>
    </div></div>
  </section>;
}
