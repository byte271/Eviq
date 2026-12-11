import { For, Show, createSignal, onCleanup, onMount, type JSX } from "solid-js";
import { Icon, type IconName } from "./icons";
import { Embedded } from "./page";
import "./settings.css";

export type Section = { id: string; group: string; label: string; hint: string; icon: IconName; keywords?: string; body: () => JSX.Element };

/** Settings take the whole window: sections on the left, the open one on the right. Escape goes back. */
export default function Settings(props: { sections: Section[]; at: string; pick: (id: string) => void; close: () => void }) {
  const [query, setQuery] = createSignal("");
  const open = () => props.sections.find(item => item.id === props.at) ?? props.sections[0];
  const shown = (item: Section) => {
    const words = query().trim().toLowerCase();
    return !words || `${item.label} ${item.hint} ${item.keywords ?? ""}`.toLowerCase().includes(words);
  };
  const groups = () => [...new Set(props.sections.map(item => item.group))];
  let root!: HTMLElement;
  const key = (e: KeyboardEvent) => { if (e.key === "Escape" && !e.defaultPrevented) { e.preventDefault(); props.close(); } };
  onMount(() => { root.focus({ preventScroll: true }); window.addEventListener("keydown", key); });
  onCleanup(() => window.removeEventListener("keydown", key));
  return <section class="settings" ref={root} tabindex={-1} aria-labelledby="settings-title">
    <nav aria-label="Settings sections">
      <button type="button" class="settings-back" onClick={props.close}><Icon name="chevron" />Back to app</button>
      <label class="settings-search"><Icon name="search" /><input type="search" aria-label="Search settings" placeholder="Search" spellcheck={false} value={query()} onInput={e => {
        setQuery(e.currentTarget.value);
        const first = props.sections.find(shown);
        if (first && !shown(open())) props.pick(first.id);
      }} /></label>
      <For each={groups()}>{group =>
        <Show when={props.sections.some(item => item.group === group && shown(item))}>
          <div class="settings-group">
            <For each={props.sections.filter(item => item.group === group && shown(item))}>{item =>
              <button type="button" aria-current={open().id === item.id ? "page" : undefined} onClick={() => props.pick(item.id)}><Icon name={item.icon} />{item.label}</button>
            }</For>
          </div>
        </Show>
      }</For>
      <Show when={!props.sections.some(shown)}><p class="settings-none">Nothing matches.</p></Show>
    </nav>
    <div class="settings-pane">
      <Show when={open()} keyed>{now => <>
        <header><h2 id="settings-title">{now.label}</h2><p>{now.hint}</p></header>
        <Embedded.Provider value={true}>{now.body()}</Embedded.Provider>
      </>}</Show>
    </div>
  </section>;
}

/** A titled card of settings rows. */
export function Group(props: { title?: string; action?: JSX.Element; children: JSX.Element }) {
  return <div class="setting-group">
    <Show when={props.title || props.action}><div class="setting-group-head"><h3>{props.title}</h3>{props.action}</div></Show>
    <div class="setting-card">{props.children}</div>
  </div>;
}

export function Setting(props: { name: JSX.Element; hint?: JSX.Element; children?: JSX.Element }) {
  return <div class="setting">
    <div class="setting-text"><b>{props.name}</b><Show when={props.hint}><small>{props.hint}</small></Show></div>
    <Show when={props.children}><div class="setting-control">{props.children}</div></Show>
  </div>;
}

export function Toggle(props: { label: string; on: boolean; set: (on: boolean) => void; disabled?: boolean }) {
  return <button type="button" role="switch" class="toggle" aria-label={props.label} aria-checked={props.on} disabled={props.disabled} onClick={() => props.set(!props.on)}><i aria-hidden="true" /></button>;
}

export function Keys(props: { keys: string }) {
  return <span class="keys">{props.keys.split(" ").map(part => <kbd>{part}</kbd>)}</span>;
}
