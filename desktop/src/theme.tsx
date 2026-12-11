import { For, createSignal } from "solid-js";
import { getCurrentWebview } from "@tauri-apps/api/webview";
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

/** What Eviq may change about its own look when asked. The first value of each is how it ships. The core holds the same table. */
const looks = {
  composer: ["soft", "pill", "boxed", "line", "glass"],
  corners: ["soft", "sharp", "round"],
  density: ["cozy", "compact", "roomy"],
  text: ["medium", "small", "large"],
  width: ["normal", "narrow", "wide"],
  bubbles: ["pill", "square", "plain"],
  mascot: ["on", "off"],
  motion: ["full", "calm", "off"],
} as const;
export type Look = { -readonly [K in keyof typeof looks]?: string } & { accent?: string };
/** Everything a change can touch, so one step back restores all of it. */
export type Snapshot = { theme: Theme; scheme: Scheme; look: Look };
const readLook = (): Look => { try { return clean(JSON.parse(localStorage.getItem("eviq.look") ?? "{}")); } catch { return {}; } };
/** Drops anything that is not a known setting with a known value. Nothing else reaches the page. */
function clean(raw: unknown): Look {
  const out: Look = {};
  if (!raw || typeof raw !== "object") return out;
  const given = raw as Record<string, unknown>;
  for (const key of Object.keys(looks) as (keyof typeof looks)[]) {
    const value = given[key];
    if (typeof value === "string" && (looks[key] as readonly string[]).includes(value)) out[key] = value;
  }
  if (typeof given.accent === "string" && /^#[0-9a-fA-F]{6}$/.test(given.accent)) out.accent = given.accent;
  return out;
}
const [look, setLook] = createSignal<Look>(readLook());
export const customized = () => Object.keys(look()).some(key => key === "accent" || look()[key as keyof typeof looks] !== looks[key as keyof typeof looks][0]);

const save = () => {
  try { localStorage.setItem("eviq.theme", theme()); localStorage.setItem("eviq.scheme", scheme()); localStorage.setItem("eviq.look", JSON.stringify(look())); } catch { /* storage can be disabled */ }
  applyTheme();
};
/** Applies what Eviq asked for and returns how things were, for Undo. */
export const currentLook = (): Record<string, string> => ({ theme: theme(), scheme: scheme(), ...look() });
export function changeLook(changes: Record<string, unknown>): Snapshot {
  const before: Snapshot = { theme: theme(), scheme: scheme(), look: look() };
  if (changes.reset === true) { setLook({}); setTheme("mono"); setScheme("dark"); }
  if (themes.includes(changes.theme as Theme)) setTheme(changes.theme as Theme);
  if (schemes.includes(changes.scheme as Scheme)) setScheme(changes.scheme as Scheme);
  const next = { ...look(), ...clean(changes) };
  if (changes.accent === "default") delete next.accent;
  setLook(next);
  save();
  return before;
}
export function restoreLook(to: Snapshot) { setTheme(to.theme); setScheme(to.scheme); setLook(to.look); save(); }
const system = window.matchMedia("(prefers-color-scheme: light)");

/** One scale for the whole window. Text size and zoom both go through it, so type, spacing and icons always grow together. */
const zooms = [0.5, 0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2];
const textScale: Record<string, number> = { small: 0.9, medium: 1, large: 1.2 };
const readZoom = () => { try { const value = Number(localStorage.getItem("eviq.zoom")); return zooms.includes(value) ? value : 1; } catch { return 1; } };
const [zoom, setZoom] = createSignal(readZoom());
/** The factor the whole window is drawn at. */
export const windowScale = () => zoom() * (textScale[look().text ?? "medium"] ?? 1);
function applyZoom() {
  document.documentElement.style.setProperty("--zoom", String(windowScale()));
  try { void getCurrentWebview().setZoom(windowScale()).catch(() => {}); } catch { /* no native window, as in a browser preview */ }
}
/** Steps the zoom in (1), out (-1), or back to 100% (0). */
export function zoomBy(step: -1 | 0 | 1) {
  const at = zooms.indexOf(zoom());
  const next = step === 0 ? 1 : zooms[Math.max(0, Math.min(zooms.length - 1, at + step))];
  setZoom(next);
  try { localStorage.setItem("eviq.zoom", String(next)); } catch { /* storage can be disabled */ }
  applyZoom();
}

/** Puts the chosen theme on the document. Called once at start and after every change. */
export function applyTheme() {
  const root = document.documentElement;
  root.dataset.theme = theme();
  root.dataset.scheme = scheme() === "system" ? (system.matches ? "light" : "dark") : scheme();
  for (const key of Object.keys(looks) as (keyof typeof looks)[]) {
    const value = look()[key];
    if (value && value !== looks[key][0]) root.dataset[key] = value; else delete root.dataset[key];
  }
  const accent = look().accent;
  if (accent) root.style.setProperty("--accent-custom", accent); else root.style.removeProperty("--accent-custom");
  root.toggleAttribute("data-accent", !!accent);
  applyZoom();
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
    <h3>Zoom</h3>
    <div class="segmented zoom" role="group" aria-label="Zoom">
      <button type="button" aria-label="Zoom out" title="Ctrl −" disabled={zoom() === zooms[0]} onClick={() => zoomBy(-1)}>−</button>
      <button type="button" aria-label="Reset zoom" title="Ctrl 0" onClick={() => zoomBy(0)}>{Math.round(zoom() * 100)}%</button>
      <button type="button" aria-label="Zoom in" title="Ctrl +" disabled={zoom() === zooms.at(-1)} onClick={() => zoomBy(1)}>+</button>
    </div>
    <h3>Your changes</h3>
    <p class="look-note">{customized() ? `Changed by asking Eviq: ${Object.entries(look()).map(([key, value]) => `${key} ${value}`).join(", ")}.` : "Ask Eviq in a chat to change how it looks, for example \"make the input box square\" or \"bigger text\"."}</p>
    <button type="button" class="quiet" disabled={!customized()} onClick={() => changeLook({ reset: true })}>Back to how Eviq ships</button>
  </Page>;
}
