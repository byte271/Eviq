import { For, type JSX, Show, createSignal, onCleanup } from "solid-js";
import { Icon, type IconName } from "./icons";

export type Task = { text: string; status: "pending" | "active" | "done" };

/** The checklist Eviq keeps with its `plan` tool, read back from the tool's own output. */
export function readPlan(content: string): Task[] {
  return content.split("\n").flatMap(line => {
    const mark = line.slice(0, 3);
    const status = mark === "[x]" ? "done" : mark === "[>]" ? "active" : mark === "[ ]" ? "pending" : undefined;
    return status && line.slice(4).trim() ? [{ text: line.slice(4).trim(), status } as Task] : [];
  });
}

/** A header button whose panel opens on hover, focus or click, and never takes over the window. */
export function Peek(props: { label: string; icon: IconName; badge?: string; children: JSX.Element }) {
  const [open, setOpen] = createSignal(false);
  let root: HTMLDivElement | undefined;
  let timer = 0;
  const later = (value: boolean, wait: number) => { clearTimeout(timer); timer = window.setTimeout(() => setOpen(value), wait); };
  onCleanup(() => clearTimeout(timer));
  return <div class="menu right peek" classList={{ open: open() }} ref={root}
    onPointerEnter={e => { if (e.pointerType === "mouse") later(true, 90); }}
    onPointerLeave={e => { if (e.pointerType === "mouse") later(false, 220); }}
    onFocusOut={e => { if (!root?.contains(e.relatedTarget as Node | null)) later(false, 0); }}
    onKeyDown={e => { if (e.key === "Escape" && open()) { e.stopPropagation(); later(false, 0); } }}>
    <button type="button" class="icon-button menu-trigger" classList={{ labelled: !!props.badge }} aria-label={props.label} title={props.label} aria-expanded={open()}
      onClick={() => { clearTimeout(timer); setOpen(value => !value); }}><Icon name={props.icon} /><Show when={props.badge}><span class="count">{props.badge}</span></Show></button>
    <div class="menu-pop peek-pop" role="group" aria-label={props.label} inert={!open()}>{props.children}</div>
  </div>;
}

export function TaskList(props: { tasks: Task[]; people: { name: string; role: string; doing: string; working: boolean }[] }) {
  return <>
    <Show when={props.tasks.length > 0} fallback={<Show when={props.people.length === 0}><p class="peek-empty">No checklist yet. Eviq keeps one for work with three or more steps.</p></Show>}>
      <h4>Tasks</h4>
      <ul class="tasks">
        <For each={props.tasks}>{task => <li data-status={task.status}><i aria-hidden="true"><Show when={task.status === "done"}><Icon name="check" /></Show></i><span>{task.text}</span><span class="sr-only">{task.status}</span></li>}</For>
      </ul>
    </Show>
    <Show when={props.people.length > 0}>
      <h4>Team</h4>
      <ul class="tasks people">
        <For each={props.people}>{one => <li data-status={one.working ? "active" : "done"}><i aria-hidden="true"><Show when={!one.working}><Icon name="check" /></Show></i><span><b>{one.name}</b> <small>{one.role}</small><Show when={one.doing}><em>{one.doing}</em></Show></span></li>}</For>
      </ul>
    </Show>
  </>;
}

/** Seconds since `since`, ticking while shown. */
export function Elapsed(props: { since: number }) {
  const [now, setNow] = createSignal(Date.now());
  const timer = window.setInterval(() => setNow(Date.now()), 1000);
  onCleanup(() => clearInterval(timer));
  const text = () => {
    const seconds = Math.max(0, Math.round((now() - props.since) / 1000));
    return seconds < 60 ? `${seconds}s` : `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
  };
  return <time>{text()}</time>;
}
