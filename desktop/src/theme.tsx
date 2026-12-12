import { createSignal } from "solid-js";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { Select } from "./select";
import { Group, Setting, Toggle } from "./settings";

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
/** Sets the zoom to one of the steps. */
export function zoomTo(next: number) {
  if (!zooms.includes(next)) return;
  setZoom(next);
  try { localStorage.setItem("eviq.zoom", String(next)); } catch { /* storage can be disabled */ }
  applyZoom();
}
/** Steps the zoom in (1), out (-1), or back to 100% (0). */
export function zoomBy(step: -1 | 0 | 1) {
  const at = zooms.indexOf(zoom());
  zoomTo(step === 0 ? 1 : zooms[Math.max(0, Math.min(zooms.length - 1, at + step))]);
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
/** Background and accent of each theme, for the small preview beside its name. */
const swatches: Record<Theme, Record<"dark" | "light", [string, string]>> = {
  mono: { dark: ["#000000", "#f5f5f7"], light: ["#ffffff", "#1d1d1f"] },
  ember: { dark: ["#100d0b", "#f08a4b"], light: ["#fbf8f4", "#a84513"] },
  graphite: { dark: ["#0e1013", "#6ea8ff"], light: ["#f5f6f8", "#1f64d6"] },
  paper: { dark: ["#15130f", "#d9c29a"], light: ["#f6f1e7", "#7a5c2e"] },
  forest: { dark: ["#0b100d", "#6fcf97"], light: ["#f3f7f3", "#1f7a48"] },
  violet: { dark: ["#0e0c14", "#a78bfa"], light: ["#f7f5fc", "#6a45d6"] },
};
const names: Record<string, string> = { calm: "Reduced", off: "Off", full: "Full", line: "Underline", plain: "No bubble" };

export function Appearance(_props: { close: () => void }) {
  const shown = (): "dark" | "light" => (scheme() === "system" ? (system.matches ? "light" : "dark") : scheme() === "light" ? "light" : "dark");
  const pick = (key: keyof typeof looks, name: string, hint: string) =>
    <Setting name={name} hint={hint}>
      <Select<string> label={name} value={look()[key] ?? looks[key][0]} options={looks[key].map(value => ({ value, label: names[value] ?? title(value) }))} onChange={value => changeLook({ [key]: value })} />
    </Setting>;
  return <>
    <Group title="Theme">
      <Setting name="Color scheme" hint="Follow the system, or stay light or dark.">
        <Select<Scheme> label="Color scheme" value={scheme()} options={schemes.map(value => ({ value, label: title(value) }))} onChange={value => { setScheme(value); keep("eviq.scheme", value); }} />
      </Setting>
      <Setting name="Theme" hint="Colours for the whole app. Each theme has a light and a dark version.">
        <span class="theme-swatch" aria-hidden="true"><i style={{ background: swatches[theme()][shown()][0] }} /><i style={{ background: swatches[theme()][shown()][1] }} /></span>
        <Select<Theme> label="Theme" value={theme()} options={themes.map(value => ({ value, label: title(value) }))} onChange={value => { setTheme(value); keep("eviq.theme", value); }} />
      </Setting>
    </Group>
    <Group title="Size and layout">
      <Setting name="Zoom" hint="Makes text and controls larger across the app. Ctrl + and Ctrl − work anywhere.">
        <Select<string> label="Zoom" value={String(zoom())} options={zooms.map(value => ({ value: String(value), label: `${Math.round(value * 100)}%` }))} onChange={value => zoomTo(Number(value))} />
      </Setting>
      {pick("text", "Text size", "Text, spacing and icons grow together.")}
      {pick("density", "Density", "How much room there is between items.")}
      {pick("width", "Conversation width", "Narrow lines are easier to read. Wide lines show more at once.")}
    </Group>
    <Group title="Details">
      {pick("corners", "Corners", "The roundness of cards, buttons and fields.")}
      {pick("composer", "Input box", "The shape of the box you type in.")}
      {pick("bubbles", "Your messages", "How your own messages are drawn in the conversation.")}
      {pick("motion", "Motion", "Reduce or turn off animations.")}
      <Setting name="Mascot" hint="The penguin that keeps you company while Eviq works.">
        <Toggle label="Mascot" on={(look().mascot ?? "on") === "on"} set={on => changeLook({ mascot: on ? "on" : "off" })} />
      </Setting>
    </Group>
    <Group title="Changes made in a chat">
      <Setting name="Reset appearance" hint={customized() ? `Eviq changed: ${Object.entries(look()).map(([key, value]) => `${key} ${value}`).join(", ")}.` : "You can also ask Eviq in a chat, for example \"make the input box square\" or \"bigger text\"."}>
        <button type="button" disabled={!customized()} onClick={() => changeLook({ reset: true })}>Reset</button>
      </Setting>
    </Group>
  </>;
}
