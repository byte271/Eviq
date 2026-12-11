import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ErrorBoundary, For, Show, createEffect, createMemo, createSignal, lazy, onCleanup, onMount } from "solid-js";
import { render } from "solid-js/web";
import { ApprovalCard, type Approval, type ApprovalDecision } from "./approval";
import HostAccess from "./host";
import { outputLines } from "./tool-output";
import { Select } from "./select";
import { approvalLabel, composerKey, ecosystemFor, workflowCommand } from "./workflow";
import type { Action } from "./timeline";
import "./style.css";
import "./polish.css";

const Markdown = lazy(() => import("./markdown"));
const NetworkPanel = lazy(() => import("./network"));
const McpPanel = lazy(() => import("./mcp"));
const Timeline = lazy(() => import("./timeline"));
const Transfer = lazy(() => import("./transfer"));
const LivePanel = lazy(() => import("./live"));
const CaptchaLive = lazy(() => import("./captcha"));

const agents = ["Claude Code", "Codex", "Cursor", "OpenCode", "Gemini CLI", "Aider", "Cline", "Roo Code", "Copilot", "Windsurf", "Goose", "Crush", "Kilo", "Amp", "Zed", "None of these", "Surprise me"];
type Screen = "welcome" | "agents" | "provider" | "workspace";
type Provider = "local" | "anthropic" | "openai";
type Session = { id: string; title: string };
type Message = { role: "user" | "assistant"; text: string };
type Diff = { path: string; before: string; after: string };
type Step = { id: string; tool: string; title: string; content?: string; summary?: string; error?: boolean };
type AgentEvent =
  | { type: "session"; id: string; context_limit: number }
  | { type: "text"; text: string }
  | { type: "response_start" }
  | { type: "response_final"; text: string | null }
  | { type: "call"; id: string; tool: string; title: string }
  | { type: "result"; id: string; outcome: { content: string; summary: string; error: boolean; diff?: Diff } }
  | { type: "context"; tokens: number }
  | { type: "notice"; text: string }
  | { type: "usage"; usage: { input: number; cache_read: number; cache_write: number } }
  | { type: "action"; action: Action }
  | ({ type: "captcha_start" } & import("./captcha").Captcha)
  | { type: "captcha_frame"; png: string }
  | { type: "captcha_end" }
  | ({ type: "approval" } & Approval)
  | { type: "done" | "error" | "cancelled" };

function readPreference<T,>(key: string, fallback: T): T {
  try { return JSON.parse(localStorage.getItem(key) ?? "null") ?? fallback; } catch { return fallback; }
}

function savePreference(key: string, value: unknown) {
  try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* storage can be disabled */ }
}

function Logo(props: { small?: boolean }) {
  return <span class={`brand ${props.small ? "small" : ""}`}>
    <svg viewBox="0 0 36 36" fill="none" aria-hidden="true"><path d="M9 9h18v4H13v3h11v4H13v3h14v4H9z" fill="currentColor" /><path d="M27 7v4h4V7zm0 18v4h4v-4z" fill="currentColor" /></svg>
    <span>Eviq</span>
  </span>;
}

function PlusIcon() {
  return <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
    <path d="M8 3v10M3 8h10" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" />
  </svg>;
}

function ReportError(props: { retry: () => void }) {
  const [preview, setPreview] = createSignal(false);
  const [version, setVersion] = createSignal(true);
  const [platform, setPlatform] = createSignal(true);
  const [error, setError] = createSignal(true);
  const [problem, setProblem] = createSignal("");
  return <main class="setup error-screen">
    <Logo />
    <span class="eyebrow">SOMETHING WENT OFF TRACK</span>
    <span class="kaomoji" aria-hidden="true">(; _ ;)</span>
    <h1>Oops! Something broke</h1>
    <p>It's not your fault. Your saved sessions are still on disk.</p>
    <div class="actions">
      <button class="primary" onClick={props.retry}>Try again <span>↻</span></button>
      <button onClick={() => setPreview(true)}>Report on GitHub <span>↗</span></button>
    </div>
    <Show when={preview()}>
      <div class="scrim">
        <section class="modal" role="dialog" aria-modal="true" aria-labelledby="report-title">
          <span class="eyebrow">DISCLOSURE PREVIEW</span>
          <h2 id="report-title">What we'll send</h2>
          <p>GitHub opens with a draft. You decide whether to submit it.</p>
          <label class="check"><input type="checkbox" checked={version()} onChange={e => setVersion(e.currentTarget.checked)} /> Desktop version</label>
          <label class="check"><input type="checkbox" checked={platform()} onChange={e => setPlatform(e.currentTarget.checked)} /> Operating system and CPU architecture</label>
          <label class="check"><input type="checkbox" checked={error()} onChange={e => setError(e.currentTarget.checked)} /> Generic desktop error category</label>
          <p class="hint">No conversation, code, paths, logs or credentials are included.</p>
          <Show when={problem()}><p class="warning" role="alert">{problem()}</p></Show>
          <div class="actions">
            <button onClick={() => setPreview(false)}>Cancel</button>
            <button class="primary" onClick={() => {
              void invoke("report_issue", { version: version(), platform: platform(), error: error() }).then(
                () => setPreview(false), (err: unknown) => setProblem(String(err)),
              );
            }}>Open draft <span>↗</span></button>
          </div>
        </section>
      </div>
    </Show>
  </main>;
}

function App() {
  const [screen, setScreen] = createSignal<Screen>(readPreference("eviq.onboarded", false) ? "workspace" : "welcome");
  const [network, setNetwork] = createSignal(false);
  const [mcp, setMcp] = createSignal(false);
  const [showTimeline, setShowTimeline] = createSignal(false);
  const [showLive, setShowLive] = createSignal(false);
  const [transfer, setTransfer] = createSignal<"export" | "import">();
  const [activity, setActivity] = createSignal<Action[]>([]);
  const [choice, setChoice] = createSignal(readPreference("eviq.agent", ""));
  const ecosystem = () => ecosystemFor(choice());
  const [provider, setProvider] = createSignal<Provider>(readPreference("eviq.provider", "local"));
  const [model, setModel] = createSignal(readPreference("eviq.model", "qwen3-coder"));
  const [key, setKey] = createSignal("");
  const [rememberKey, setRememberKey] = createSignal(false);
  const [legacyKey, setLegacyKey] = createSignal(false);
  const [migrateKey, setMigrateKey] = createSignal(false);
  const [connected, setConnected] = createSignal(false);
  const [testing, setTesting] = createSignal(false);
  const [providerIssue, setProviderIssue] = createSignal("");
  const [projects, setProjects] = createSignal<string[]>(readPreference("eviq.projects", []));
  const [project, setProject] = createSignal(projects()[0] ?? "");
  const [sessions, setSessions] = createSignal<Session[]>([]);
  const [session, setSession] = createSignal<string>();
  const liveScope = createMemo(() => {
    const id = session();
    return showLive() && id && project() ? { id, project: project() } : undefined;
  });
  const hostScope = createMemo(() => {
    const id = session();
    return id && project() ? { id, project: project() } : undefined;
  });
  const [messages, setMessages] = createSignal<Message[]>([]);
  const [reply, setReply] = createSignal("");
  const [steps, setSteps] = createSignal<Step[]>([]);
  const [diffs, setDiffs] = createSignal<Diff[]>([]);
  const [selectedDiff, setSelectedDiff] = createSignal(0);
  const [approval, setApproval] = createSignal<Approval>();
  const [captcha, setCaptcha] = createSignal<import("./captcha").Captcha>();
  const [context, setContext] = createSignal(0);
  const [contextLimit, setContextLimit] = createSignal(0);
  const [draft, setDraft] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [done, setDone] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  const [issue, setIssue] = createSignal("");
  const [notice, setNotice] = createSignal("");
  let timeline: HTMLDivElement | undefined;

  const name = (path: string) => path.split(/[\\/]/).filter(Boolean).at(-1) ?? path;
  const contextPercent = () => contextLimit() ? Math.min(100, Math.round(context() * 100 / contextLimit())) : 0;
  const activeDiff = () => diffs()[selectedDiff()];

  createEffect(() => {
    const selected = provider();
    setLegacyKey(false);
    setMigrateKey(false);
    if (screen() !== "provider" || selected === "local") return;
    let current = true;
    onCleanup(() => { current = false; });
    void invoke<boolean>("legacy_key_available", { provider: selected }).then(available => {
      if (current) setLegacyKey(available);
    }).catch(() => {});
  });

  async function listSessions(target: string) {
    if (!target) return;
    try {
      const list = await invoke<Session[]>("session_data", { project: target });
      if (target === project()) setSessions(list);
    } catch (err) { setIssue(String(err)); }
  }

  function clearTurn() {
    setSession(undefined); setMessages([]); setReply(""); setSteps([]); setDiffs([]); setSelectedDiff(0); setActivity([]);
    setApproval(undefined); setContext(0); setContextLimit(0); setIssue(""); setDone(false);
    setNotice("");
  }

  function pickProject(target: string) {
    if (busy()) return;
    clearTurn();
    setSessions([]);
    setProject(target);
    setProjects(paths => {
      const ordered = [target, ...paths.filter(path => path !== target)].slice(0, 20);
      savePreference("eviq.projects", ordered);
      return ordered;
    });
    void listSessions(target);
  }

  async function browse() {
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const path = await open({ directory: true, multiple: false, title: "Open a project" });
      if (typeof path === "string") pickProject(path);
    } catch (err) { setIssue(String(err)); }
  }

  async function loadSession(id: string) {
    if (busy()) return;
    const target = project();
    clearTurn();
    setSession(id);
    try {
      const history = await invoke<{ messages: Message[]; actions: Action[] }>("session_data", { project: target, session: id });
      if (target === project() && id === session() && !busy()) {
        setMessages(history.messages);
        setActivity(history.actions);
      }
    } catch (err) { setIssue(String(err)); }
  }

  function agentEvent(event: AgentEvent) {
    switch (event.type) {
      case "session": setSession(event.id); setContextLimit(event.context_limit); break;
      case "context": setContext(event.tokens); break;
      case "notice": setNotice(event.text); break;
      case "captcha_start": setShowLive(false); setCaptcha(event); break;
      case "captcha_frame": setCaptcha(old => old && { ...old, png: event.png }); break;
      case "captcha_end": setCaptcha(undefined); break;
      case "action": setActivity(actions => [...actions, event.action]); break;
      case "usage": {
        const { input, cache_read, cache_write } = event.usage;
        if (input + cache_read + cache_write > 0) setContext(input + cache_read + cache_write);
        break;
      }
      case "response_start": setReply(""); break;
      case "response_final":
        setReply("");
        if (event.text) {
          const text = event.text;
          setMessages(old => [...old, { role: "assistant", text }]);
        }
        requestAnimationFrame(() => { if (timeline) timeline.scrollTop = timeline.scrollHeight; });
        break;
      case "text":
        setReply(old => old + event.text);
        requestAnimationFrame(() => { if (timeline) timeline.scrollTop = timeline.scrollHeight; });
        break;
      case "call":
        setSteps(old => [...old, { id: event.id, tool: event.tool, title: event.title }]);
        break;
      case "result": {
        setSteps(old => old.map(step => step.id === event.id ? { ...step, ...event.outcome } : step));
        const change = event.outcome.diff;
        if (change) setDiffs(old => [...old.filter(item => item.path !== change.path), change]);
        break;
      }
      case "approval":
        setApproval(event);
        requestAnimationFrame(() => { if (timeline) timeline.scrollTop = timeline.scrollHeight; });
        break;
      case "error":
      case "done":
      case "cancelled":
        if (event.type === "error") setFailed(true);
        setDone(event.type === "done"); setBusy(false); setReply(""); setApproval(undefined); setCaptcha(undefined); void listSessions(project()); break;
    }
  }

  onMount(() => {
    let live = true;
    let detach: (() => void) | undefined;
    void listen<AgentEvent>("agent", event => agentEvent(event.payload)).then(unlisten => {
      if (live) detach = unlisten;
      else unlisten();
    }).catch(() => setFailed(true));
    const initialProject = project();
    let nextFrame = 0;
    const firstFrame = requestAnimationFrame(() => {
      nextFrame = requestAnimationFrame(() => {
        if (initialProject && initialProject === project() && !busy()) void listSessions(initialProject);
      });
    });
    onCleanup(() => { live = false; detach?.(); cancelAnimationFrame(firstFrame); cancelAnimationFrame(nextFrame); });
  });

  function finishSetup() {
    savePreference("eviq.onboarded", true);
    setScreen("workspace");
  }

  async function connect() {
    if (testing()) return;
    setTesting(true);
    setProviderIssue("");
    try {
      await invoke("connect", {
        connection: { provider: provider(), model: model().trim(), key: key() },
        remember: rememberKey(),
        migrate: migrateKey(),
      });
      setConnected(true);
      savePreference("eviq.provider", provider());
      savePreference("eviq.model", model().trim());
      setKey("");
      finishSetup();
    } catch (err) { setProviderIssue(String(err)); }
    finally { setTesting(false); }
  }

  async function forgetKey() {
    if (testing()) return;
    setTesting(true);
    setProviderIssue("");
    try {
      await invoke("forget_key", { provider: provider() });
      setKey("");
      if (provider() === readPreference("eviq.provider", "local")) setConnected(false);
    } catch (err) { setProviderIssue(String(err)); }
    finally { setTesting(false); }
  }

  async function send() {
    if (busy() || !draft().trim()) return;
    const prompt = draft().trim();
    const command = workflowCommand(ecosystem(), prompt);
    if (command) {
      setDraft("");
      switch (command.action) {
        case "clear": clearTurn(); return;
        case "resume": {
          const found = command.id ? sessions().find(item => item.id === command.id) : sessions().find(item => item.id !== session());
          if (found) await loadSession(found.id);
          else setNotice("No matching previous session in this workspace.");
          return;
        }
        case "approvals": setNotice(`${approvalLabel(ecosystem())}: Desktop asks before writes and non-read-only commands unless you allowed the same action for this session.`); return;
        case "model": if (command.name) setModel(command.name); setScreen("provider"); return;
      }
    }
    if (!project()) { await browse(); return; }
    if (!connected()) { setScreen("provider"); return; }
    setDraft(""); setBusy(true); setIssue(""); setReply(""); setDone(false); setNotice("");
    if (ecosystem() !== "claude-code" || prompt !== "/compact") setMessages(old => [...old, { role: "user", text: prompt }]);
    try { await invoke("send_prompt", { project: project(), session: session(), prompt, ecosystem: ecosystem() }); }
    catch (err) { setBusy(false); setIssue(String(err)); }
  }

  async function decide(decision: ApprovalDecision) {
    const id = approval()?.id;
    if (id === undefined) return;
    try {
      await invoke("respond", { decision: { id, decision } });
      if (approval()?.id === id) setApproval(undefined);
    } catch (err) { setIssue(String(err)); }
  }

  return <Show when={!failed()} fallback={<ReportError retry={() => { setFailed(false); setIssue(""); }} />}>
    <Show when={screen() === "welcome"}>
      <main class="setup welcome">
        <Logo />
        <div class="welcome-art" aria-hidden="true"><svg viewBox="0 0 80 80"><path d="M40 5v70M5 40h70M15 15l50 50m0-50L15 65" stroke="currentColor" stroke-width="6" stroke-linecap="round" /></svg></div>
        <span class="eyebrow">A LOCAL WORKSPACE FOR GOOD WORK</span>
        <h1>Welcome to Eviq</h1>
        <p>A coding agent that keeps your work in view and leaves the decisions that matter to you.</p>
        <button class="primary" onClick={() => setScreen("agents")}>Get started <span>→</span></button>
        <small>Nothing runs until you ask. (^_^)</small>
      </main>
    </Show>
    <Show when={screen() === "agents"}>
      <main class="setup chooser">
        <Logo />
        <div class="setup-heading">
          <span class="eyebrow">01 / YOUR WORKFLOW</span>
          <h1>Which agent do you use most?</h1>
          <p>Start with what feels familiar. We'll remember your choice on this computer.</p>
        </div>
        <div class="choices" aria-label="Choose an agent">
          <For each={agents}>{(agent, index) => <button classList={{ choice: true, surprise: agent === "Surprise me" }} data-order={index()} onClick={() => {
            const selected = agent === "Surprise me" ? agents[Math.floor(Math.random() * (agents.length - 2))] : agent;
            setChoice(selected); savePreference("eviq.agent", selected); setScreen("provider");
          }}><span>{agent}</span><svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true"><path d={agent === "Surprise me" ? "M8 1v14M1 8h14M3 3l10 10m0-10L3 13" : "m4 4 8 8m0-7v7H5"} fill="none" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" /></svg></button>}</For>
        </div>
        <button class="quiet" onClick={() => setScreen("welcome")}>← Back</button>
      </main>
    </Show>
    <Show when={screen() === "provider"}>
      <main class="setup provider">
        <Logo />
        <div class="setup-heading">
          <span class="eyebrow">02 / YOUR MODEL</span>
          <h1>Connect a model</h1>
          <p>Use a local model or connect directly to your provider.</p>
        </div>
        <form onSubmit={e => { e.preventDefault(); void connect(); }}>
          <div class="provider-field"><span>Provider</span><Select<Provider> label="Provider" value={provider()} disabled={testing()} options={[
            { value: "local", label: "Local · Ollama" }, { value: "anthropic", label: "Anthropic" }, { value: "openai", label: "OpenAI" },
          ]} onChange={selected => {
            setProvider(selected); setKey(""); setProviderIssue("");
            setModel(selected === "local" ? "qwen3-coder" : selected === "anthropic" ? "claude-sonnet-4-6" : "gpt-5");
          }} /></div>
          <label>Model<input required disabled={testing()} value={model()} onInput={e => setModel(e.currentTarget.value)} spellcheck={false} /></label>
          <Show when={provider() !== "local"} fallback={<p class="hint">Tests the local model service at 127.0.0.1:11434.</p>}>
            <label>API key<input type="password" disabled={testing() || migrateKey()} value={key()} onInput={e => setKey(e.currentTarget.value)} autocomplete="off" spellcheck={false} /></label>
            <p class="hint">Leave blank to use the key saved for this provider. Keys are never saved in desktop preferences or included in reports.</p>
            <label class="check"><input type="checkbox" checked={rememberKey()} disabled={testing()} onChange={e => {
              setRememberKey(e.currentTarget.checked);
              if (!e.currentTarget.checked) setMigrateKey(false);
            }} /> Save this key in the OS keychain after testing</label>
            <Show when={legacyKey()}>
              <label class="check"><input type="checkbox" checked={migrateKey()} disabled={testing() || !rememberKey() || !!key()} onChange={e => setMigrateKey(e.currentTarget.checked)} /> Move the existing Eviq CLI key into the OS keychain</label>
              <p class="hint">After testing and saving, Eviq removes this provider’s plaintext CLI key. The CLI will then need an environment key or a separate login.</p>
            </Show>
            <button type="button" disabled={testing()} onClick={() => void forgetKey()}>Forget saved key</button>
          </Show>
          <Show when={providerIssue()}><p class="warning" role="alert">{providerIssue()}</p></Show>
          <div class="actions">
            <button type="button" disabled={testing()} onClick={finishSetup}>Set up later</button>
            <button type="submit" class="primary" disabled={testing()}>{testing() ? "Testing…" : "Test & connect"} <span>→</span></button>
          </div>
        </form>
      </main>
    </Show>
    <Show when={screen() === "workspace"}>
      <main class="workspace">
        <header class="top"><Logo small /><span class="top-label">WORKSPACE</span>
          <nav class="workspace-nav" aria-label="Workspace tools">
            <button class="quiet" onClick={() => setNetwork(true)}>Network</button>
            <button class="quiet" onClick={() => setShowTimeline(true)}>Timeline</button>
            <button class="quiet" disabled={!session() || !!captcha()} aria-expanded={showLive()} onClick={() => setShowLive(open => !open)}>Live desktop</button>
            <button class="quiet" disabled={busy()} onClick={() => setMcp(true)}>MCP</button>
            <Show when={hostScope()} keyed>{scope => <HostAccess project={scope.project} session={scope.id} busy={busy()} />}</Show>
          </nav>
          <button class="quiet model-control" title={connected() ? model() : undefined} disabled={busy()} onClick={() => setScreen("provider")}>{connected() ? model() : "Connect model"} <span>↗</span></button>
        </header>
        <Show when={network()}><NetworkPanel close={() => setNetwork(false)} /></Show>
        <Show when={mcp()}><McpPanel project={project()} profile={ecosystem()} close={() => setMcp(false)} /></Show>
        <Show when={showTimeline()}><Timeline actions={activity()} project={project()} session={session()} busy={busy()} close={() => setShowTimeline(false)} /></Show>
        <Show when={liveScope()} keyed>{scope =>
          <LivePanel project={scope.project} session={scope.id} busy={busy()} close={() => setShowLive(false)} />
        }</Show>
        <Show when={captcha()}>{challenge => <CaptchaLive challenge={challenge()} />}</Show>
        <Show when={transfer()} keyed>{mode => <Transfer mode={mode} project={project()} session={session()} close={() => setTransfer(undefined)}
          restored={(target, id) => {
            setTransfer(undefined);
            pickProject(target);
            void loadSession(id);
          }} />}</Show>
        <aside class="side">
          <div class="pane-heading"><span>PROJECTS</span><button aria-label="Open project" disabled={busy()} onClick={() => void browse()}><PlusIcon /></button></div>
          <For each={projects()} fallback={<p class="hint">Open a folder to start.</p>}>{path =>
            <button classList={{ row: true, current: path === project() }} title={path} disabled={busy()} onClick={() => pickProject(path)}>{name(path)}</button>
          }</For>
          <div class="pane-heading session-header"><span>SESSIONS</span><button aria-label="New session" disabled={busy() || !project()} onClick={clearTurn}><PlusIcon /></button></div>
          <For each={sessions()} fallback={<p class="hint">No saved sessions here yet.</p>}>{item => <button classList={{ row: true, current: item.id === session() }} disabled={busy()} onClick={() => void loadSession(item.id)}>{item.title || item.id}</button>}</For>
          <div class="pane-heading session-header"><span>TRANSFER</span></div>
          <button class="row" disabled={busy() || !session()} onClick={() => setTransfer("export")}>Export workspace</button>
          <button class="row" disabled={busy()} onClick={() => setTransfer("import")}>Import workspace</button>
          <span class="sidebar-foot">{choice() && choice() !== "None of these" ? `Familiar with ${choice()}` : "Your work stays in view."}</span>
        </aside>
        <section class="chat">
          <div class="chat-head">
            <h2>{project() ? name(project()) : "Your workspace"}</h2>
            <span class="context" title={`${context()} tokens in active context`}>Context <b>{contextLimit() ? `${contextPercent()}%` : "—"}</b></span>
          </div>
          <div class="timeline" ref={timeline}>
            <Show when={messages().length > 0} fallback={<div class="empty"><span class="reaction" aria-hidden="true">(^_^)/</span><h2>Make something good.</h2><p>{project() ? "Ask a question or describe what you want to build." : "Open a project and give the agent a starting point."}</p>
              <Show when={!project()}><button onClick={() => void browse()}>Open a project <span>↗</span></button></Show></div>}>
              <For each={messages()}>{message => <article class={`message ${message.role}`}><span class="eyebrow">{message.role === "user" ? "YOU" : "EVIQ"}</span><Markdown text={message.text} /></article>}</For>
              <Show when={reply()}><article class="message assistant"><span class="eyebrow">EVIQ</span><Markdown text={reply()} /></article></Show>
              <For each={steps()}>{step => <details class="step"><summary><span>{step.error ? "!" : "○"} {step.tool}</span>{step.title}</summary>
                <Show when={step.tool === "read" || step.tool === "edit"} fallback={<pre>{step.content ?? "Running…"}</pre>}>
                  <pre class="numbered-output"><For each={outputLines(step.tool, step.content ?? "Running…")}>{line =>
                    line.number
                      ? <><span class="output-number" aria-hidden="true">{line.number}</span><code>{line.text || "\n"}</code></>
                      : <span class="output-note">{line.text || "\n"}</span>
                  }</For></pre>
                </Show>
              </details>}</For>
            </Show>
            <Show when={approval()}>{card => <ApprovalCard card={card()} decide={decision => void decide(decision)} />}</Show>
          </div>
          <Show when={issue()}><p class="warning chat-warning" role="alert">{issue()}</p></Show>
          <form class="composer" onSubmit={e => { e.preventDefault(); void send(); }}>
            <textarea aria-label="Message for Eviq" placeholder="What should we work on?" rows={2} value={draft()} onInput={e => setDraft(e.currentTarget.value)} onKeyDown={e => {
              const action = composerKey(ecosystem(), e);
              if (action === "send" && !busy()) { e.preventDefault(); void send(); }
              if (action === "newline") {
                e.preventDefault();
                e.currentTarget.setRangeText("\n", e.currentTarget.selectionStart, e.currentTarget.selectionEnd, "end");
                setDraft(e.currentTarget.value);
              }
            }} />
            <div class="compose-actions"><span role="status">{busy() ? "Working… (._.)" : notice() || (done() ? "Turn finished. (^_^)" : `Enter to send · ${ecosystem() === "claude-code" ? "Alt + Enter" : ecosystem() === "codex" ? "Ctrl + J" : "Shift + Enter"} for a new line`)}</span>
              <Show when={busy()} fallback={<button class="primary" type="submit" disabled={!draft().trim()}>Send <span>↑</span></button>}>
                <button type="button" onClick={() => void invoke("stop")}>Stop <span>■</span></button>
              </Show>
            </div>
          </form>
        </section>
        <aside class="review">
          <div class="pane-heading"><span>DIFF REVIEW</span><span class="count">{diffs().length}</span></div>
          <Show when={diffs().length > 0} fallback={<div class="review-empty"><span>±</span><p>File changes will appear here.</p></div>}>
            <For each={diffs()}>{(diff, index) => <button classList={{ row: true, current: index() === selectedDiff() }} onClick={() => setSelectedDiff(index())}>{diff.path}</button>}</For>
            <Show when={activeDiff()}>{diff => <pre class="diff"><For each={diffLines(diff().before, diff().after)}>{line => <span class={line[0] === "+" ? "added" : line[0] === "-" ? "removed" : ""}>{line}{"\n"}</span>}</For></pre>}</Show>
          </Show>
        </aside>
      </main>
    </Show>
  </Show>;
}

function diffLines(before: string, after: string) {
  const a = before.split("\n"), b = after.split("\n");
  let first = 0, last = 0;
  while (first < a.length && first < b.length && a[first] === b[first]) first++;
  while (last < a.length - first && last < b.length - first && a[a.length - last - 1] === b[b.length - last - 1]) last++;
  return [
    ...a.slice(Math.max(0, first - 3), first).map(line => `  ${line}`),
    ...a.slice(first, a.length - last).map(line => `- ${line}`),
    ...b.slice(first, b.length - last).map(line => `+ ${line}`),
    ...b.slice(b.length - last, b.length - last + 3).map(line => `  ${line}`),
  ].slice(0, 1000);
}

render(() => <ErrorBoundary fallback={(_, reset) => <ReportError retry={reset} />}><App /></ErrorBoundary>, document.getElementById("root")!);
