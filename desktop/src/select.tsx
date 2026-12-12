import { For, Show, createSignal, createUniqueId, onCleanup, onMount } from "solid-js";
import { selectKey } from "./select-keys";
import "./select.css";

type Option<T> = { value: T; label: string };

export function Select<T extends string>(props: {
  label: string; value: T; options: readonly Option<T>[]; onChange: (value: T) => void; disabled?: boolean;
}) {
  const id = createUniqueId();
  const [open, setOpen] = createSignal(false);
  const [active, setActive] = createSignal(0);
  const selected = () => Math.max(0, props.options.findIndex(option => option.value === props.value));
  let root!: HTMLDivElement;

  function choose(index: number) {
    const option = props.options[index];
    if (option) props.onChange(option.value);
    setOpen(false);
  }

  function keydown(event: KeyboardEvent) {
    const next = selectKey(event.key, open(), open() ? active() : selected(), props.options.length);
    if (!next) return;
    if (next.action !== "blur") event.preventDefault();
    if (next.action === "dismiss") {
      event.stopPropagation();
    }
    if (next.action === "blur" || next.action === "dismiss") {
      setOpen(false);
    } else if (next.action === "choose") {
      choose(next.index);
    } else {
      setActive(next.index);
      setOpen(true);
    }
  }

  onMount(() => {
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && !root.contains(event.target)) setOpen(false);
    };
    window.addEventListener("pointerdown", dismiss);
    onCleanup(() => window.removeEventListener("pointerdown", dismiss));
  });

  return <div class="custom-select" ref={root}>
    <button class="select-trigger" type="button" role="combobox" aria-label={props.label}
      aria-expanded={open()} aria-controls={open() ? id : undefined}
      aria-activedescendant={open() ? `${id}-${active()}` : undefined}
      disabled={props.disabled} onKeyDown={keydown} onBlur={() => setOpen(false)}
      onClick={() => { setActive(selected()); setOpen(value => !value); }}>
      <span>{props.options[selected()]?.label}</span>
      <svg viewBox="0 0 16 16" aria-hidden="true"><path d="m4 6 4 4 4-4" /></svg>
    </button>
    <Show when={open() && !props.disabled}>
      <ul id={id} class="select-options" role="listbox" aria-label={props.label}>
        <For each={props.options}>{(option, index) =>
          <li id={`${id}-${index()}`} role="option" aria-selected={option.value === props.value}
            classList={{ active: active() === index() }}
            onPointerDown={event => event.preventDefault()} onPointerEnter={() => setActive(index())}
            onClick={() => choose(index())}>
            <span>{option.label}</span><Show when={option.value === props.value}><span aria-hidden="true">✓</span></Show>
          </li>
        }</For>
      </ul>
    </Show>
  </div>;
}
