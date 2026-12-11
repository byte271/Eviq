import { invoke } from "@tauri-apps/api/core";
import { For, Show, createSignal, onMount } from "solid-js";
import { Select } from "./select";
import "./network.css";
import "./transfer.css";

type Code = "none" | "diff" | "full";
type Receipt = { key: string; sha256: string };
type Report = { status: "Safe" | "Risky" | "Rejected"; details: string[]; session?: string };
const filters = [{ name: "Eviq workspace", extensions: ["eviq"] }];
const validHex = (value: string) => /^[a-f0-9]{64}$/i.test(value);

export default function Transfer(props: {
  mode: "export" | "import"; project: string; session?: string;
  close: () => void; restored: (project: string, session: string) => void;
}) {
  let dialog!: HTMLDialogElement;
  const [code, setCode] = createSignal<Code>("none");
  const [redact, setRedact] = createSignal(true);
  const [file, setFile] = createSignal("");
  const [destination, setDestination] = createSignal(props.project);
  const [sha, setSha] = createSignal("");
  const [key, setKey] = createSignal("");
  const [receipt, setReceipt] = createSignal<Receipt>();
  const [report, setReport] = createSignal<Report>();
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [copied, setCopied] = createSignal("");
  onMount(() => dialog.showModal());

  async function choose(kind: "file" | "destination") {
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const path = await open(kind === "file" ? { title: "Open Eviq package", filters } : {
        title: "Choose an untrusted destination folder", directory: true,
      });
      if (typeof path !== "string") return;
      if (kind === "file") setFile(path); else setDestination(path);
      setReport(undefined);
      setError("");
    } catch (err) { setError(String(err)); }
  }
  async function exportPackage() {
    setError("");
    setBusy(true);
    try {
      const { save } = await import("@tauri-apps/plugin-dialog");
      const path = await save({ title: "Export encrypted workspace", defaultPath: `eviq-${props.session}.eviq`, filters });
      if (!path) return;
      setReceipt(await invoke<Receipt>("workspace_transfer", { project: props.project, request: {
        operation: "export", file: path, session: props.session, code: code(), redact: redact(),
      } }));
    } catch (err) { setError(String(err)); }
    finally { setBusy(false); }
  }
  async function importPackage(apply: boolean) {
    setError("");
    setBusy(true);
    try {
      const project = destination();
      const next = await invoke<Report>("workspace_transfer", { project, request: {
        operation: "import", file: file(), sha256: sha().trim(), key: key().trim(), apply,
      } });
      setReport(next);
      if (next.session) { setKey(""); props.restored(project, next.session); }
    } catch (err) { setError(String(err)); }
    finally { setBusy(false); }
  }
  async function copy(field: HTMLInputElement, label: string) {
    setCopied("");
    try {
      if (!navigator.clipboard?.writeText) throw new Error("Clipboard unavailable");
      await navigator.clipboard.writeText(field.value);
      setCopied(`${label} copied.`);
    } catch {
      field.focus();
      field.select();
      if (document.execCommand("copy")) setCopied(`${label} copied.`);
      else setCopied(`${label} selected. Press Ctrl+C (⌘C on Mac) to copy.`);
    }
  }

  return <dialog class="workspace-dialog transfer-dialog" ref={dialog} onClose={props.close}
    onCancel={event => { if (busy()) event.preventDefault(); }} aria-labelledby="transfer-heading">
    <header><div><span class="eyebrow">WORKSPACE TRANSFER</span><h2 id="transfer-heading">{props.mode === "export" ? "Export workspace" : "Import workspace"}</h2></div>
      <button disabled={busy()} onClick={() => dialog.close()}>Close</button></header>
    <Show when={error()}><p class="issue" role="alert">{error()}</p></Show>
    <Show when={props.mode === "export"} fallback={
      <form onSubmit={event => { event.preventDefault(); void importPackage(false); }}>
        <fieldset disabled={busy()}>
          <div class="transfer-path"><span>Encrypted package<small>{file() || "No package selected"}</small></span>
            <button type="button" onClick={() => void choose("file")}>Choose file</button></div>
          <div class="transfer-path"><span>Destination<small>{destination() || "No folder selected"}</small></span>
            <button type="button" onClick={() => void choose("destination")}>Choose folder</button></div>
          <p class="hint">Use an untrusted destination. A package with full code requires an empty folder.</p>
          <label>Sender's SHA-256<input required spellcheck={false} autocomplete="off" value={sha()} placeholder="64 hexadecimal characters"
            onInput={event => { setSha(event.currentTarget.value); setReport(undefined); }} /></label>
          <label>Encryption key<input required type="password" autocomplete="off" value={key()} placeholder="64 hexadecimal characters"
            onInput={event => { setKey(event.currentTarget.value); setReport(undefined); }} /></label>
        </fieldset>
        <Show when={report()}>{value =>
          <section class="transfer-report" data-status={value().status} aria-live="polite">
            <h3>{value().status}</h3>
            <Show when={value().status === "Safe"}><p class="hint">No known package risks detected. A scan cannot prove a package is safe.</p></Show>
            <Show when={value().details.length}><ul><For each={value().details}>{detail => <li>{detail}</li>}</For></ul></Show>
            <p class="hint">Nothing has been restored. Imported workspaces remain untrusted.</p>
          </section>
        }</Show>
        <div class="actions">
          <button disabled={busy() || !file() || !destination() || !validHex(sha().trim()) || !validHex(key().trim())}>{busy() ? "Working…" : "Scan package"}</button>
          <Show when={report() && report()?.status !== "Rejected"}><button type="button" class="primary" disabled={busy()}
            onClick={() => void importPackage(true)}>{report()?.status === "Risky" ? "Restore anyway" : "Restore workspace"}</button></Show>
        </div>
      </form>
    }>
      <Show when={receipt()} fallback={
        <form onSubmit={event => { event.preventDefault(); void exportPackage(); }}>
          <p class="hint">Export the selected session as an encrypted .eviq package. Choose how much code to include.</p>
          <fieldset disabled={busy()}>
            <div class="transfer-field"><span>Code to include</span><Select<Code> label="Code to include" value={code()} onChange={setCode} disabled={busy()} options={[
              { value: "none", label: "None — session only" }, { value: "diff", label: "Diff — changes since the task began" },
              { value: "full", label: "Full — workspace code and snapshots" },
            ]} /></div>
            <label class="transfer-checkbox"><input type="checkbox" checked={redact()} onChange={event => setRedact(event.currentTarget.checked)} /> Redact personal information</label>
            <p class="hint">Redaction replaces recognized personal identifiers. Recognized secrets are excluded or block export regardless of this setting.</p>
          </fieldset>
          <div class="actions"><button class="primary" disabled={busy() || !props.session}>{busy() ? "Exporting…" : "Save encrypted package"}</button></div>
        </form>
      }>{value => {
        let keyField!: HTMLInputElement;
        let shaField!: HTMLInputElement;
        return <section>
          <h3>Encrypted package saved</h3>
          <p class="hint">Save the key before closing. Share it privately, separate from the package. The recipient also needs the SHA-256.</p>
          <label>Encryption key<span class="transfer-copy"><input ref={keyField} readonly value={value().key} /><button onClick={() => void copy(keyField, "Key")}>Copy key</button></span></label>
          <label>SHA-256<span class="transfer-copy"><input ref={shaField} readonly value={value().sha256} /><button onClick={() => void copy(shaField, "SHA-256")}>Copy SHA-256</button></span></label>
          <p class="hint" role="status">{copied()}</p>
        </section>;
      }}</Show>
    </Show>
  </dialog>;
}
