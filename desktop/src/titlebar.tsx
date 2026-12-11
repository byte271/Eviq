import { Show, createSignal, onCleanup, onMount } from "solid-js";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { windowScale } from "./theme";
import "./titlebar.css";

const windows = navigator.userAgent.includes("Windows");
if (windows) document.documentElement.dataset.os = "windows";

/** The window's own top edge on Windows: a drag strip in the theme's colours with minimize, maximize and close. Other systems keep their native bar. */
export default function TitleBar() {
  const [full, setFull] = createSignal(false);
  const act = (run: (w: ReturnType<typeof getCurrentWindow>) => Promise<unknown>) => { try { void run(getCurrentWindow()).catch(() => {}); } catch { /* no native window, as in a browser preview */ } };
  onMount(() => {
    if (!windows) return;
    const sync = () => act(w => w.isMaximized().then(setFull));
    sync();
    window.addEventListener("resize", sync);
    onCleanup(() => window.removeEventListener("resize", sync));
  });
  return <Show when={windows}>
    <header class="titlebar" style={{ zoom: 1 / windowScale() }} data-tauri-drag-region>
      <button type="button" aria-label="Minimize" tabindex={-1} onClick={() => act(w => w.minimize())}><svg viewBox="0 0 10 10" aria-hidden="true"><path d="M0 5h10" /></svg></button>
      <button type="button" aria-label={full() ? "Restore" : "Maximize"} tabindex={-1} onClick={() => act(w => w.toggleMaximize())}><svg viewBox="0 0 10 10" aria-hidden="true"><path d={full() ? "M2.5 2.5v-2h7v7h-2M.5 2.5h7v7h-7z" : "M.5.5h9v9h-9z"} /></svg></button>
      <button type="button" class="titlebar-close" aria-label="Close" tabindex={-1} onClick={() => act(w => w.close())}><svg viewBox="0 0 10 10" aria-hidden="true"><path d="m0 0 10 10M10 0 0 10" /></svg></button>
    </header>
  </Show>;
}
