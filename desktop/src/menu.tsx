import { For, type JSX, createSignal, onCleanup } from "solid-js";
import { Icon, type IconName } from "./icons";

export type MenuItem = { label: string; icon: IconName; hint?: string; disabled?: boolean; current?: boolean; danger?: boolean; run?: () => void; /** Options that slide out beside this one while it is hovered or focused. */ sub?: MenuItem[] };

/** A button whose options pop out of it on hover, focus or click. */
export function Menu(props: { label: string; icon?: IconName; items: MenuItem[]; align?: "left" | "right"; up?: boolean; disabled?: boolean; title?: string; children?: JSX.Element }) {
  const [open, setOpen] = createSignal(false);
  const [branch, setBranch] = createSignal(-1);
  let root: HTMLDivElement | undefined;
  let timer = 0;
  const later = (value: boolean, wait: number) => { clearTimeout(timer); timer = window.setTimeout(() => { setOpen(value); if (!value) setBranch(-1); }, wait); };
  const options = () => { const pop = document.activeElement?.closest(".menu-pop") ?? root?.querySelector(".menu-pop"); return [...(pop?.querySelectorAll<HTMLButtonElement>(":scope > [role^=menuitem]:not(:disabled), :scope > .menu-sub > [role^=menuitem]:not(:disabled)") ?? [])]; };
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
      const at = (document.activeElement as HTMLElement | null)?.closest<HTMLElement>(".menu-sub");
      if (e.key === "ArrowRight" && at && !document.activeElement?.closest(".menu-sub > .menu-pop")) { e.preventDefault(); setBranch(Number(at.dataset.index)); const pop = at.querySelector<HTMLElement>(".menu-pop"); if (pop) { pop.inert = false; (pop.querySelector<HTMLButtonElement>("[aria-checked=true]:not(:disabled)") ?? pop.querySelector<HTMLButtonElement>("button:not(:disabled)"))?.focus(); } }
      if (e.key === "ArrowLeft" && document.activeElement?.closest(".menu-sub > .menu-pop")) { e.preventDefault(); setBranch(-1); at?.querySelector("button")?.focus(); }
    }}>
    <button type="button" class="icon-button menu-trigger" classList={{ labelled: !!props.children }} aria-label={props.label} title={props.title} disabled={props.disabled} aria-haspopup="menu" aria-expanded={open()}
      onClick={() => { clearTimeout(timer); setBranch(-1); setOpen(value => !value); }}>{props.icon && <Icon name={props.icon} />}{props.children}</button>
    <div class="menu-pop" role="menu" aria-label={props.label} inert={!open()}>
      <For each={props.items}>{(item, index) => {
        const row = (entry: MenuItem, parent: boolean) => <button type="button" role={entry.current === undefined ? "menuitem" : "menuitemradio"} aria-checked={entry.current} aria-haspopup={parent ? "menu" : undefined} aria-expanded={parent ? branch() === index() : undefined} classList={{ danger: !!entry.danger }} disabled={entry.disabled}
          onClick={() => { if (parent) { setBranch(value => value === index() ? -1 : index()); return; } later(false, 0); setBranch(-1); entry.run?.(); }}>
          <span>{entry.label}<small>{entry.hint}</small></span><Icon name={parent ? "caret" : entry.current && !entry.icon.startsWith("depth") ? "check" : entry.icon} />
        </button>;
        return item.sub
          ? <div class="menu-sub" classList={{ open: branch() === index() }} data-index={index()} onPointerEnter={e => { if (e.pointerType === "mouse") setBranch(index()); }} onPointerLeave={e => { if (e.pointerType === "mouse") setBranch(-1); }}>
            {row(item, true)}
            <div class="menu-pop" role="menu" aria-label={item.label} inert={branch() !== index()}><For each={item.sub}>{entry => row(entry, false)}</For></div>
          </div>
          : row(item, false);
      }}</For>
    </div>
  </div>;
}
