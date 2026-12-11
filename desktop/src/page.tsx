import { type JSX, Show, createContext, onCleanup, onMount, useContext } from "solid-js";
import { Icon } from "./icons";

/** Set inside Settings, where a page is one section of a larger page and brings no header of its own. */
export const Embedded = createContext(false);

/** A tool that takes over the main area in place of the conversation. Escape or Back returns to it. */
export default function Page(props: { id: string; eyebrow: string; title: string; back: () => void; locked?: boolean; class?: string; actions?: JSX.Element; children: JSX.Element }) {
  if (useContext(Embedded)) {
    return <div class={`page-embed ${props.class ?? ""}`}>
      <Show when={props.actions}><div class="page-actions">{props.actions}</div></Show>
      {props.children}
    </div>;
  }
  let root!: HTMLElement;
  const key = (e: KeyboardEvent) => { if (e.key === "Escape" && !e.defaultPrevented && !props.locked) { e.preventDefault(); props.back(); } };
  onMount(() => { root.focus({ preventScroll: true }); window.addEventListener("keydown", key); });
  onCleanup(() => window.removeEventListener("keydown", key));
  return <section class={`page ${props.class ?? ""}`} ref={root} tabindex={-1} aria-labelledby={props.id}>
    <header class="page-head">
      <button type="button" class="quiet page-back" disabled={props.locked} onClick={props.back}><Icon name="chevron" />Back</button>
      <div><span class="eyebrow">{props.eyebrow}</span><h2 id={props.id}>{props.title}</h2></div>
      <Show when={props.actions}><div class="page-actions">{props.actions}</div></Show>
    </header>
    <div class="page-body">{props.children}</div>
  </section>;
}
