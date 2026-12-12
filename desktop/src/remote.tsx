import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { createEffect, createSignal, For, onCleanup, onMount, Show } from "solid-js";
import { Group, Setting } from "./settings";
import { boundedRows, type PhoneRow } from "./phone-tools";

type Invitation = { id: string; host: string; name: string; discoverable: boolean; code: string; pixels: boolean[] };
type Action = { type: string; scope: string; text?: string; id: string };
type Event = { type: string; check: string; request: string; command: Action };
type Source = {
  project: () => string;
  snapshot: () => object;
  perform: (cmd: Action) => Promise<void | PhoneRow[]>;
};

export function createRemote(source: Source) {
  const [link, setLink] = createSignal<Invitation>();
  const [status, setStatus] = createSignal("");
  const [confirm, setConfirm] = createSignal<Event>();
  const [error, setError] = createSignal("");
  const [starting, setStarting] = createSignal(false);
  const [ack, setAck] = createSignal<{ id: string; error: string; rows?: PhoneRow[] }>({ id: "", error: "" });
  let root = "";
  let pending = false;

  async function revoke() {
    setLink(undefined);
    setAck({ id: "", error: "" });
    setConfirm(undefined);
    setStatus("");
    await invoke("unpair");
  }

  async function start(host: string, tailscale: string) {
    root = source.project();
    setStarting(true);
    setError("");
    try {
      const invitation = await invoke<Invitation>("pair", { host, tailscale: tailscale || null });
      setStatus("Waiting for iPhone");
      setLink(invitation);
    } catch (err) { setError(String(err)); }
    finally { setStarting(false); }
  }

  onMount(() => {
    const subscription = listen<{ id: string; event: Event }>("phone", async ({ payload }) => {
      if (payload.id !== link()?.id) return;
      const event = payload.event;
      switch (event.type) {
        case "confirm": setConfirm(event); break;
        case "dismiss": setConfirm(undefined); break;
        case "expired": await revoke(); setError("Link expired. Start pairing again."); break;
        case "online": setStatus("Connected"); break;
        case "offline": setStatus("Waiting to reconnect"); break;
        case "command": {
          const cmd = event.command;
          if (pending || root !== source.project() || typeof cmd?.id !== "string" || cmd.id === ack().id) return;
          pending = true;
          try {
            const rows = await source.perform(cmd);
            if (payload.id === link()?.id && root === source.project())
              setAck({ id: cmd.id, error: "", rows: rows ? boundedRows(rows) : undefined });
          } catch (err) {
            if (payload.id === link()?.id) setAck({ id: cmd.id, error: String(err).slice(0, 600) });
          } finally { pending = false; }
        }
      }
    });
    onCleanup(() => { void subscription.then(remove => remove()); });
  });

  // Keep the newest update under backpressure. Never enqueue a frame per model token.
  let timer: number | undefined;
  let sendLatest: () => void;
  createEffect(() => {
    const id = link()?.id;
    if (!id) return;
    if (!root || root !== source.project()) { void revoke(); return; }
    const state = source.snapshot();
    const receipt = ack();
    sendLatest = () => {
      if (link()?.id !== id) return;
      // Truncation may cut between UTF-16 surrogate halves. Swift requires valid scalar pairs.
      const snapshot = JSON.stringify({ ...state, type: "state", ack: receipt },
        (_, value) => typeof value === "string" ? value.replace(/[\uD800-\uDFFF]/gu, "�") : value);
      void invoke("publish", { id, snapshot }).catch(err => setError(String(err)));
    };
    if (timer === undefined) timer = window.setTimeout(() => { timer = undefined; sendLatest(); }, 65);
  });
  onCleanup(() => { clearTimeout(timer); if (link()) void revoke(); });

  function Panel() {
    const [hosts, setHosts] = createSignal<string[]>([]);
    const [selected, setSelected] = createSignal("");
    const [routes, setRoutes] = createSignal<string[]>([]);
    const [route, setRoute] = createSignal("");
    onMount(async () => {
      try {
        const list = await invoke<string[]>("addresses");
        const local = list.filter(ip => !ip.startsWith("100."));
        setHosts(local);
        setRoutes(list.filter(ip => ip.startsWith("100.")));
        setSelected(local[0] ?? "");
      } catch (err) { setError(String(err)); }
    });
    const answer = (allow: boolean) => invoke("confirm_phone", { id: link()?.id, request: confirm()?.request, allow });
    return <>
      <Group title="iPhone">
        <Show when={link()} keyed fallback={
          <>
            <Setting name={source.project() ? "Pair an iPhone" : "Open a project first"}
              hint="Connect your iPhone and computer to the same local network to pair.">
              <Show when={hosts().length !== 1}>
                <select aria-label="Local network" value={selected()} onChange={e => setSelected(e.currentTarget.value)}>
                  <For each={hosts()} fallback={<option>No local network</option>}>{host => <option value={host}>{host}</option>}</For>
                </select>
              </Show>
              <button disabled={!selected() || !source.project() || starting()} onClick={() => void start(selected(), route())}>Pair</button>
            </Setting>
            <Show when={routes().length}>
              <Setting name="Access after pairing" hint="Choose a Tailscale address to reconnect away from home.">
                <select aria-label="Access after pairing" value={route()} onChange={e => setRoute(e.currentTarget.value)}>
                  <option value="">Local network only</option>
                  <For each={routes()}>{ip => <option value={ip}>Tailscale · {ip}</option>}</For>
                </select>
              </Setting>
            </Show>
          </>}>
          {invite => <>
            <Setting name={status()} hint={invite.name + " · This project only"}>
              <button onClick={() => void revoke()}>Revoke access</button>
            </Setting>
            <Show when={status() === "Waiting for iPhone"}>
              <Show when={confirm()} fallback={
                <Setting name={invite.discoverable ? "Scan with Eviq or enter this code" : "Discovery unavailable. Scan the QR code."} hint="Expires in three minutes. Your phone can manage this project, restore files, approve actions, use saved models and change agent settings.">
                  <div style={{"text-align":"center"}}>
                    <canvas aria-label="Pairing QR code" ref={canvas => {
                      const n = Math.sqrt(invite.pixels.length);
                      canvas.width = canvas.height = (n + 8) * 4;
                      const ctx = canvas.getContext("2d")!;
                      ctx.fillStyle = "white";
                      ctx.fillRect(0, 0, canvas.width, canvas.height);
                      ctx.fillStyle = "black";
                      invite.pixels.forEach((dark, i) => {
                        if (dark) ctx.fillRect((i % n + 4) * 4, (Math.floor(i / n) + 4) * 4, 4, 4);
                      });
                    }} />
                    <Show when={invite.discoverable}><h2>{invite.code.slice(0,4)} {invite.code.slice(4)}</h2></Show>
                  </div>
                </Setting>}>
                <Setting name={"Verify " + confirm()?.check} hint="Allow only if these digits match your iPhone.">
                  <button onClick={() => void answer(false)}>Deny</button>
                  <button onClick={() => void answer(true)}>Allow</button>
                </Setting>
              </Show>
            </Show>
          </>}
        </Show>
      </Group>
      <Show when={error()}><p role="alert">{error()}</p></Show>
    </>;
  }
  return { Panel, active: () => !!link() };
}
