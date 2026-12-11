import { For, createSignal } from "solid-js";
import Page from "./page";

const themes = ["mono", "ember", "graphite", "paper", "forest", "violet"] as const;
const schemes = ["system", "dark", "light"] as const;
type Theme = (typeof themes)[number];
type Scheme = (typeof schemes)[number];

const stored = <T extends string>(key: string, allowed: readonly T[], fallback: T): T => {
  try { const value = localStorage.getItem(key); return allowed.includes(value as T) ? (value as T) : fallback; } catch { return fallback; }
};
const [theme, setTheme] = createSignal<Theme>(stored("eviq.theme", themes, "mono"));
const [scheme, setScheme] = createSignal<Scheme>(stored("eviq.scheme", schemes, "dark"));
const system = window.matchMedia("(prefers-color-scheme: light)");

/** Puts the chosen theme on the document. Called once at start and after every change. */
export function applyTheme() {
  const root = document.documentElement;
  root.dataset.theme = theme();
  root.dataset.scheme = scheme() === "system" ? (system.matches ? "light" : "dark") : scheme();
}
system.addEventListener("change", applyTheme);

const keep = (key: string, value: string) => { try { localStorage.setItem(key, value); } catch { /* storage can be disabled */ } applyTheme(); };
const title = (name: string) => name[0].toUpperCase() + name.slice(1);

export function Appearance(props: { close: () => void }) {
  const shown = () => (scheme() === "system" ? (system.matches ? "light" : "dark") : scheme());
  return <Page id="appearance-title" eyebrow="Settings" title="Appearance" back={props.close} class="appearance">
    <h3>Mode</h3>
    <div class="segmented" role="group" aria-label="Light or dark">
      <For each={schemes}>{name => <button type="button" aria-pressed={scheme() === name} onClick={() => { setScheme(name); keep("eviq.scheme", name); }}>{title(name)}</button>}</For>
    </div>
    <h3>Theme</h3>
    <div class="themes">
      <For each={themes}>{name =>
        <button type="button" class="theme-card" aria-pressed={theme() === name} onClick={() => { setTheme(name); keep("eviq.theme", name); }}>
          <i data-theme={name} data-scheme={shown()} aria-hidden="true"><b /><b /><u /></i>{title(name)}
        </button>}</For>
    </div>
  </Page>;
}
