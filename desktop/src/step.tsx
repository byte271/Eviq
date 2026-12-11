import { For, Show, createSignal, createUniqueId } from "solid-js";
import { Icon } from "./icons";
import { outputLines } from "./tool-output";

export type Step = { id: string; tool: string; title: string; content?: string; summary?: string; error?: boolean; at?: number; end?: number };

export function StepCard(props: { step: Step }) {
  const [open, setOpen] = createSignal(false);
  const body = createUniqueId();
  const running = () => props.step.content === undefined;
  return <section classList={{ step: true, open: open(), failed: props.step.error, running: running() }}>
    <button class="step-head" type="button" aria-expanded={open()} aria-controls={body} onClick={() => setOpen(value => !value)}>
      <Icon name="caret" />
      <span class="step-tool">{props.step.tool}</span>
      <span class="step-title">{props.step.title.startsWith(`${props.step.tool} `) ? props.step.title.slice(props.step.tool.length + 1) : props.step.title}</span>
      <span class="step-state">{running() ? "Running" : props.step.error ? "Failed" : "Done"}</span>
    </button>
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
