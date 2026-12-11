import { For, type JSX, createSignal, onCleanup } from "solid-js";
import { Icon, type IconName } from "./icons";

export type MenuItem = { label: string; icon: IconName; hint?: string; disabled?: boolean; current?: boolean; danger?: boolean; run: () => void };

/** A button whose options pop out of it on hover, focus or click. */
export function Menu(props: { label: string; icon: IconName; items: MenuItem[]; align?: "left" | "right"; up?: boolean; disabled?: boolean; title?: string; children?: JSX.Element }) {
  const [open, setOpen] = createSignal(false);
  let root: HTMLDivElement | undefined;
  let timer = 0;
  const later = (value: boolean, wait: number) => { clearTimeout(timer); timer = window.setTimeout(() => setOpen(value), wait); };
  const options = () => [...(root?.querySelectorAll<HTMLButtonElement>("[role^=menuitem]:not(:disabled)") ?? [])];
  const move = (step: number) => {
    const list = options();
    if (list.length) list[(list.indexOf(document.activeElement as HTMLButtonElement) + step + list.length) % list.length].focus();
  };
  onCleanup(() => clearTimeout(timer));

  return <div class="menu" classList={{ open: open(), right: props.align === "right", up: !!props.up }} ref={root}
    onPointerEnter={e => { if (e.pointerType === "mouse") later(true, 90); }}
    onPointerLeave={e => { if (e.pointerType === "mouse") later(false, 220); }}
    onFocusOut={e => { if (!root?.contains(e.relatedTarget as Node | null)) later(false, 0); }}
    onKeyDown={e => {
      if (e.key === "Escape" && open()) { e.stopPropagation(); later(false, 0); root?.querySelector("button")?.focus(); }
      if (e.key === "ArrowDown") { e.preventDefault(); if (!open()) { clearTimeout(timer); setOpen(true); } queueMicrotask(() => move(1)); }
      if (e.key === "ArrowUp" && open()) { e.preventDefault(); move(-1); }
    }}>
    <button type="button" class="icon-button menu-trigger" classList={{ labelled: !!props.children }} aria-label={props.label} title={props.title} disabled={props.disabled} aria-haspopup="menu" aria-expanded={open()}
      onClick={() => { clearTimeout(timer); setOpen(value => !value); }}><Icon name={props.icon} />{props.children}</button>
    <div class="menu-pop" role="menu" aria-label={props.label} inert={!open()}>
      <For each={props.items}>{item => <button type="button" role={item.current === undefined ? "menuitem" : "menuitemradio"} aria-checked={item.current} classList={{ danger: !!item.danger }} disabled={item.disabled} onClick={() => { later(false, 0); item.run(); }}>
        <span>{item.label}<small>{item.hint}</small></span><Icon name={item.current ? "check" : item.icon} />
      </button>}</For>
    </div>
  </div>;
}
