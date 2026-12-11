import { For, Show, createSignal, onCleanup, onMount } from "solid-js";
import { Icon } from "./icons";
import type { MenuItem } from "./menu";

const [at, setAt] = createSignal<{ x: number; y: number; items: MenuItem[] }>();

/** Opens the app's own menu where the pointer is, in place of the browser's. */
export function menuAt(event: MouseEvent, items: MenuItem[]) {
  event.preventDefault();
  event.stopPropagation();
  if (items.length) setAt({ x: event.clientX, y: event.clientY, items });
}

/** What the app offers for text selected in the conversation, ahead of Copy. Set once by the app. */
export const selection: { items?: (picked: string) => MenuItem[] } = {};

const copy = (text: string) => void navigator.clipboard?.writeText(text);

/** What a right-click offers anywhere nothing more specific claimed it: the selection, a code block, a text field. */
function fallback(event: MouseEvent) {
  const target = event.target as HTMLElement;
  const picked = window.getSelection()?.toString() ?? "";
  const field = target.closest<HTMLInputElement | HTMLTextAreaElement>("input:not([type=checkbox]):not([type=radio]), textarea");
  const code = target.closest("pre");
  const items: MenuItem[] = [];
  if (field) {
    const secret = field.type === "password";
    const chosen = field.value.slice(field.selectionStart ?? 0, field.selectionEnd ?? 0);
    const put = (text: string) => { field.focus(); field.setRangeText(text, field.selectionStart ?? 0, field.selectionEnd ?? 0, "end"); field.dispatchEvent(new InputEvent("input", { bubbles: true })); };
    items.push(
      { label: "Cut", icon: "copy", disabled: !chosen || secret || field.disabled, run: () => { copy(chosen); put(""); } },
      { label: "Copy", icon: "copy", disabled: !chosen || secret, run: () => copy(chosen) },
      { label: "Paste", icon: "import", disabled: field.disabled || field.readOnly, run: () => void navigator.clipboard?.readText().then(put, () => {}) },
      { label: "Select all", icon: "check", disabled: !field.value, run: () => { field.focus(); field.select(); } },
    );
  } else {
    if (picked.trim()) {
      if (target.closest(".message")) items.push(...(selection.items?.(picked.trim()) ?? []));
      items.push({ label: "Copy", icon: "copy", run: () => copy(picked) });
    }
    if (code) items.push({ label: "Copy code", icon: "copy", run: () => copy(code.innerText) });
  }
  menuAt(event, items);
}

/** Draws the open menu. Mount it once. */
export function ContextMenu() {
  let pop: HTMLDivElement | undefined;
  const [place, setPlace] = createSignal({ left: 0, top: 0 });
  const close = () => setAt(undefined);
  const key = (event: KeyboardEvent) => {
    if (!at()) return;
    const list = [...(pop?.querySelectorAll<HTMLButtonElement>("button:not(:disabled)") ?? [])];
    if (event.key === "Escape") { event.preventDefault(); event.stopPropagation(); close(); }
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const step = event.key === "ArrowDown" ? 1 : -1;
      list[(list.indexOf(document.activeElement as HTMLButtonElement) + step + list.length) % list.length]?.focus();
    }
  };
  const away = (event: Event) => { if (!pop?.contains(event.target as Node)) close(); };
  onMount(() => {
    window.addEventListener("contextmenu", fallback);
    window.addEventListener("pointerdown", away, true);
    window.addEventListener("keydown", key, true);
    window.addEventListener("blur", close);
    window.addEventListener("resize", close);
    window.addEventListener("wheel", away, { passive: true });
  });
  onCleanup(() => {
    window.removeEventListener("contextmenu", fallback);
    window.removeEventListener("pointerdown", away, true);
    window.removeEventListener("keydown", key, true);
    window.removeEventListener("blur", close);
    window.removeEventListener("resize", close);
    window.removeEventListener("wheel", away);
  });
  return <Show when={at()} keyed>{menu => <div class="menu-pop context-pop" role="menu" aria-label="Actions" style={{ left: `${place().left}px`, top: `${place().top}px` }}
    ref={el => { pop = el; queueMicrotask(() => {
      // Keep the whole menu on screen: flip it to the other side of the pointer near an edge.
      const box = el.getBoundingClientRect();
      setPlace({ left: menu.x + box.width > innerWidth - 8 ? Math.max(8, menu.x - box.width) : menu.x, top: menu.y + box.height > innerHeight - 8 ? Math.max(8, menu.y - box.height) : menu.y });
      el.classList.add("shown");
    }); }}>
    <For each={menu.items}>{item => <button type="button" role="menuitem" classList={{ danger: !!item.danger }} disabled={item.disabled} onClick={() => { close(); item.run?.(); }}>
      <span>{item.label}<Show when={item.hint}><small>{item.hint}</small></Show></span><Icon name={item.icon} />
    </button>}</For>
  </div>}</Show>;
}
