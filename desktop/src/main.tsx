import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { ErrorBoundary, For, Show, createEffect, createMemo, createSignal, lazy, onCleanup, onMount } from "solid-js";
import { render } from "solid-js/web";
import { ApprovalCard, type Approval, type ApprovalDecision } from "./approval";
import { Logo } from "./brand";
import { Mascot, kitchenState } from "./cooking";
import { Menu } from "./menu";
import HostAccess from "./host";
import { Icon } from "./icons";
import { StepCard, type Step } from "./step";
import { Select } from "./select";
import { approvalLabel, composerKey, ecosystemFor, workflowCommand } from "./workflow";
import type { Action } from "./timeline";
import "./style.css";
import "./polish.css";
import "./home.css";

const Markdown = lazy(() => import("./markdown"));
import { MemberSession, TeamDialog, TeamPanel, fullName, logged, person, type Entry, type Member, type Plan } from "./team";
const NetworkPanel = lazy(() => import("./network"));
const McpPanel = lazy(() => import("./mcp"));
const SkillLibrary = lazy(() => import("./skills"));
const Timeline = lazy(() => import("./timeline"));
const Transfer = lazy(() => import("./transfer"));
const LivePanel = lazy(() => import("./live"));
const CaptchaLive = lazy(() => import("./captcha"));

const agents = ["Claude Code", "Codex", "Cursor", "OpenCode", "Gemini CLI", "Aider", "Cline", "Roo Code", "Copilot", "Windsurf", "Goose", "Crush", "Kilo", "Amp", "Zed", "None of these", "Surprise me"];
type Screen = "welcome" | "agents" | "provider" | "workspace";
type Provider = "local" | "anthropic" | "openai";
type Session = { id: string; title: string };
type Message = { role: "user" | "assistant" | "step"; text: string };
type Diff = { path: string; before: string; after: string };
type AgentEvent =
  | { type: "session"; id: string; context_limit: number }
  | { type: "text"; text: string }
  | { type: "response_start" }
  | { type: "response_final"; text: string | null }
  | { type: "call"; id: string; tool: string; title: string }
  | { type: "result"; id: string; outcome: { content: string; summary: string; error: boolean; diff?: Diff } }
  | { type: "context"; tokens: number }
  | { type: "notice"; text: string }
  | { type: "reload"; prompt: string | null }
  | { type: "checkpoints"; items: Checkpoint[] }
  | ({ type: "team_plan" } & Plan)
  | ({ type: "team" } & Member)
  | ({ type: "team_log" } & Entry)
  | { type: "undelivered"; notes: { member: number | null; text: string }[] }
  | { type: "usage"; usage: { input: number; cache_read: number; cache_write: number } }
  | { type: "action"; action: Action }
  | ({ type: "captcha_start" } & import("./captcha").Captcha)
  | { type: "captcha_frame"; png: string }
  | { type: "captcha_end" }
  | ({ type: "approval" } & Approval)
  | { type: "done" | "error" | "cancelled" };

type Checkpoint = { n: number; label: string; prompt: boolean; time: number };
const sessionCommands = new Set(["/undo", "/rewind", "/checkpoints", "/fork", "/name", "/usage", "/export"]);

function readPreference<T,>(key: string, fallback: T): T {
  try { return JSON.parse(localStorage.getItem(key) ?? "null") ?? fallback; } catch { return fallback; }
}

function savePreference(key: string, value: unknown) {
  try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* storage can be disabled */ }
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
  const [skills, setSkills] = createSignal(false);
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
  const [query, setQuery] = createSignal("");
  const [info, setInfo] = createSignal<{ branch: string | null; isolated: boolean }>({ branch: null, isolated: false });
  const [sentPulse, setSentPulse] = createSignal(false);
  let timeline: HTMLDivElement | undefined;
  let dock: HTMLDivElement | undefined;
  let composer: HTMLTextAreaElement | undefined;
  let pinned = true;

  const calm = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const home = () => messages().length === 0 && !busy() && !session();
  const shownSessions = createMemo(() => {
    const words = query().trim().toLowerCase().split(/\s+/).filter(Boolean);
    return sessions().filter(item => words.every(word => (item.title || item.id).toLowerCase().includes(word)));
  });
  const sessionTitle = () => sessions().find(item => item.id === session())?.title
    || messages().find(message => message.role === "user")?.text.split("\n")[0]
    || (project() ? name(project()) : "Your workspace");
  const [effort, setEffort] = createSignal<Effort | "">(readPreference("eviq.effort", ""));
  // Full access is never restored on launch: it has to be chosen again each time the app starts.
  const [mode, setMode] = createSignal<Mode>((saved => saved === "full" || !modes.some(item => item.value === saved) ? "ask" : saved)(readPreference<Mode>("eviq.mode", "ask")));
  const [checkpoints, setCheckpoints] = createSignal<Checkpoint[]>();
  const [renaming, setRenaming] = createSignal<string>();
  const [teamPlan, setTeamPlan] = createSignal<Plan>();
  const [teamMembers, setTeamMembers] = createSignal<Member[]>([]);
  const [pickTeam, setPickTeam] = createSignal(false);
  const [teamLog, setTeamLog] = createSignal<Entry[]>([]);
  const [openMember, setOpenMember] = createSignal<number>();
  const member = () => teamMembers().find(item => item.id === openMember());
  let reload: { prompt: string | null } | undefined;
  let quiet = false;
  const [confirmFull, setConfirmFull] = createSignal(false);
  const pickMode = (value: Mode) => { setMode(value); savePreference("eviq.mode", value); };
  const [folded, setFolded] = createSignal(readPreference("eviq.sidebar.folded", false));
  const fold = () => { setFolded(value => !value); savePreference("eviq.sidebar.folded", folded()); };
  const kitchen = () => !busy() && !done() ? undefined : kitchenState({
    approval: !!approval(), done: done() && !busy(), failed: !busy() && !!issue(), streaming: !!reply(),
    running: steps().filter(step => step.content === undefined).at(-1)?.tool, started: steps().length > 0,
  });

  function follow(force = false) {
    requestAnimationFrame(() => {
      if (timeline && (force || pinned)) timeline.scrollTo({ top: timeline.scrollHeight, behavior: force && !calm() ? "smooth" : "auto" });
    });
  }

  function fit() {
    if (!composer) return;
    composer.style.height = "auto";
    composer.style.height = `${Math.min(composer.scrollHeight, 220)}px`;
  }

  function glide(change: () => void) {
    const before = dock?.getBoundingClientRect().top;
    change();
    if (!dock || before === undefined || calm()) return;
    const moved = before - dock.getBoundingClientRect().top;
    if (Math.abs(moved) > 1) dock.animate([{ transform: `translateY(${moved}px)` }, { transform: "none" }], { duration: 460, easing: "cubic-bezier(.2,.8,.2,1)" });
  }

  function liftDraft(text: string) {
    if (!composer || calm()) return;
    const box = composer.getBoundingClientRect();
    const ghost = document.createElement("div");
    ghost.className = "send-ghost";
    ghost.textContent = text;
    Object.assign(ghost.style, { left: `${box.left}px`, top: `${box.top}px`, width: `${box.width}px`, maxHeight: `${box.height}px` });
    document.body.append(ghost);
    ghost.animate([{ opacity: .9, transform: "none" }, { opacity: 0, transform: "translateY(-34px)" }], { duration: 260, easing: "cubic-bezier(.3,0,.7,1)" }).finished.finally(() => ghost.remove());
  }

  async function attach() {
    try {
      const { open } = await import("@tauri-apps/plugin-dialog");
      const picked = await open({ multiple: true, defaultPath: project(), title: "Attach files from this project" });
      const root = project().replace(/[\\/]+$/, "");
      const inside = (Array.isArray(picked) ? picked : picked ? [picked] : [])
        .filter(path => path.startsWith(root) && /[\\/]/.test(path.charAt(root.length)))
        .map(path => `@${path.slice(root.length + 1).replaceAll("\\", "/")}`);
      if (picked && inside.length === 0) { setNotice("Attach files from inside the open project."); return; }
      if (inside.length) {
        setDraft(text => `${text}${text && !/\s$/.test(text) ? " " : ""}${inside.join(" ")} `);
        setNotice("");
        composer?.focus();
        requestAnimationFrame(fit);
      }
    } catch (err) { setIssue(String(err)); }
  }

  createEffect(() => {
    const target = project();
    setInfo({ branch: null, isolated: false });
    if (!target || screen() !== "workspace") return;
    let current = true;
    onCleanup(() => { current = false; });
    void invoke<{ branch: string | null; isolated: boolean }>("project_info", { project: target }).then(found => {
      if (current) setInfo(found);
    }).catch(() => {});
  });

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
    glide(() => {
      setSession(undefined); setMessages([]); setReply(""); setSteps([]); setDiffs([]); setSelectedDiff(0); setActivity([]);
      setApproval(undefined); setTeamPlan(undefined); setTeamMembers([]); setTeamLog([]); setOpenMember(undefined); setContext(0); setContextLimit(0); setIssue(""); setDone(false);
      setNotice("");
    });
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

  /** Shows the session as the core now has it, after an undo, rewind or fork changed it. */
  async function refresh(prompt: string | null) {
    const target = project(), id = session();
    if (!id) return;
    try {
      const history = await invoke<{ messages: Message[]; actions: Action[] }>("session_data", { project: target, session: id });
      if (target !== project() || id !== session() || busy()) return;
      glide(() => { setMessages(history.messages); setActivity(history.actions); setSteps([]); setDiffs([]); setSelectedDiff(0); setDone(false); });
      if (prompt && !draft()) { setDraft(prompt); fit(); composer?.focus(); }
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
        pinned = true;
        follow();
      }
    } catch (err) { setIssue(String(err)); }
  }

  function agentEvent(event: AgentEvent) {
    switch (event.type) {
      case "session": setSession(event.id); setContextLimit(event.context_limit); break;
      case "context": setContext(event.tokens); break;
      case "notice": setNotice(event.text); break;
      case "reload": reload = event; break;
      case "checkpoints": setCheckpoints(event.items); break;
      case "team_plan": setTeamPlan(event); setTeamMembers([]); setTeamLog([]); setOpenMember(undefined); follow(); break;
      case "undelivered":
        if (!draft()) { setDraft(event.notes.map(note => note.text).join("\n")); fit(); }
        setNotice("Eviq finished before reading your note. It is back in the box.");
        break;
      case "team_log": setTeamLog(old => logged(old, event)); if (openMember() === event.id) follow(); break;
      case "team": setTeamMembers(old => old.some(item => item.id === event.id) ? old.map(item => item.id === event.id ? event : item) : [...old, event]); break;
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
        follow();
        break;
      case "text":
        setReply(old => old + event.text);
        follow();
        break;
      case "call":
        setSteps(old => [...old, { id: event.id, tool: event.tool, title: event.title }]);
        setMessages(old => [...old, { role: "step", text: event.id }]);
        follow();
        break;
      case "result": {
        setSteps(old => old.map(step => step.id === event.id ? { ...step, ...event.outcome } : step));
        const change = event.outcome.diff;
        if (change) setDiffs(old => [...old.filter(item => item.path !== change.path), change]);
        break;
      }
      case "approval":
        setApproval(event);
        follow(true);
        break;
      case "error":
      case "done":
      case "cancelled":
        if (event.type === "error") setFailed(true);
        setTeamLog(old => old.map(item => item.pending ? { ...item, pending: false, lost: true } : item));
        setDone(event.type === "done" && !quiet); quiet = false; setBusy(false); setReply(""); setApproval(undefined); setCaptcha(undefined); void listSessions(project());
        if (reload) { void refresh(reload.prompt); reload = undefined; }
        break;
    }
  }

  onMount(() => {
    const keys = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "b" && screen() === "workspace") { e.preventDefault(); fold(); }
    };
    window.addEventListener("keydown", keys);
    onCleanup(() => window.removeEventListener("keydown", keys));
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

  /** Runs a session command in the core without adding it to the conversation. */
  async function run(command: string) {
    if (busy() || !project() || !session()) return;
    quiet = true; setBusy(true); setIssue(""); setNotice(""); setDone(false);
    try { await invoke("send_prompt", { project: project(), session: session(), prompt: command, ecosystem: ecosystem(), mode: "ask", effort: null }); }
    catch (err) { quiet = false; setBusy(false); setIssue(String(err)); }
  }

  /** While Eviq works, what you type goes to it, or to the team member you have open, at its next step. */
  async function interject() {
    const text = draft().trim();
    const to = member();
    if (!text) return;
    if (to && to.state !== "working") { setNotice(`${person(to.member)} has finished. Go back to tell Eviq instead.`); return; }
    try {
      await invoke("steer", { member: to?.id ?? null, text });
      setDraft(""); fit(); setNotice("");
      if (to) setTeamLog(old => [...old, { id: to.id, kind: "user", text, pending: true }]);
      else setMessages(old => [...old, { role: "user", text }]);
      pinned = true; follow();
    } catch (error) { setNotice(String(error)); }
  }

  async function send() {
    if (busy()) { await interject(); return; }
    if (!draft().trim()) return;
    const prompt = draft().trim();
    if (session() && !prompt.includes("\n") && sessionCommands.has(prompt.split(/\s+/)[0])) { setDraft(""); fit(); await run(prompt); return; }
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
    liftDraft(prompt);
    setSentPulse(true);
    glide(() => {
      setDraft(""); setBusy(true); setIssue(""); setReply(""); setDone(false); setNotice(""); setTeamPlan(undefined); setTeamMembers([]); setTeamLog([]); setOpenMember(undefined);
      if (ecosystem() !== "claude-code" || prompt !== "/compact") setMessages(old => [...old, { role: "user", text: prompt }]);
      fit();
    });
    pinned = true;
    follow(true);
    try { await invoke("send_prompt", { project: project(), session: session(), prompt, ecosystem: ecosystem(), mode: mode(), effort: effort() || null }); }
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
          <p class="hint">Shortcuts and commands follow {choice() && choice() !== "None of these" ? choice() : "Eviq defaults"}. <button type="button" class="link" disabled={testing()} onClick={() => setScreen("agents")}>Change</button></p>
          <div class="actions">
            <button type="button" disabled={testing()} onClick={finishSetup}>Set up later</button>
            <button type="submit" class="primary" disabled={testing()}>{testing() ? "Testing…" : "Test & connect"} <span>→</span></button>
          </div>
        </form>
      </main>
    </Show>
    <Show when={screen() === "workspace"}>
      <main classList={{ workspace: true, reviewing: diffs().length > 0, folded: folded() }}>
        <Show when={network()}><NetworkPanel close={() => setNetwork(false)} /></Show>
        <Show when={skills()}><SkillLibrary project={project()} close={() => setSkills(false)} /></Show>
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
        <aside class="side" inert={folded()}>
          <div class="side-brand"><Logo small /></div>
          <button classList={{ row: true, nav: true, current: home() }} disabled={busy()} onClick={clearTurn}><Icon name="home" />Home</button>
          <label class="side-search"><Icon name="search" /><input type="search" aria-label="Search sessions" placeholder="Search sessions" value={query()} onInput={e => setQuery(e.currentTarget.value)} spellcheck={false} /></label>
          <button class="row nav" disabled={busy() || !project()} onClick={() => { clearTurn(); composer?.focus(); }}><Icon name="plus" />New session</button>
          <div class="pane-heading session-header"><span>PROJECTS</span><button aria-label="Open project" disabled={busy()} onClick={() => void browse()}><Icon name="plus" /></button></div>
          <div class="side-scroll">
            <For each={projects()} fallback={<p class="hint">Open a folder to start.</p>}>{path => <>
              <button classList={{ row: true, project: true, open: path === project() }} title={path} disabled={busy()} onClick={() => pickProject(path)}><Icon name="folder" /><span>{name(path)}</span></button>
              <Show when={path === project()}>
                <div class="session-list">
                  <For each={shownSessions()} fallback={<p class="hint">{query().trim() ? "No sessions match." : "No saved sessions here yet."}</p>}>{item =>
                    <button classList={{ row: true, current: item.id === session() }} title={item.title || item.id} disabled={busy()} onClick={() => void loadSession(item.id)}>{item.title || item.id}</button>
                  }</For>
                </div>
              </Show>
            </>}</For>
          </div>
        </aside>
        <section classList={{ chat: true, home: home() }}>
          <div class="chat-head">
            <button class="icon-button" aria-label={folded() ? "Show sidebar" : "Hide sidebar"} title={`${folded() ? "Show" : "Hide"} sidebar (Ctrl+B)`} aria-pressed={!folded()} onClick={fold}><Icon name="sidebar" /></button>
            <h2>{home() ? "" : sessionTitle()}</h2>
            <nav class="workspace-nav" aria-label="Workspace tools">
              <Show when={contextLimit()}><span class="context" title={`${context()} tokens in active context`}>Context <b>{contextPercent()}%</b></span></Show>
              <Show when={session()}>
                <Menu label="Session" icon="clock" align="right" disabled={busy()} items={[
                  { label: "Undo last prompt", hint: "Restore files and conversation", icon: "undo", run: () => void run("/undo") },
                  { label: "Checkpoints", hint: "Rewind or branch from any step", icon: "clock", run: () => void run("/rewind") },
                  { label: "Fork session", hint: "Continue in a copy; this one stays", icon: "branch", run: () => void run("/fork") },
                  { label: "Rename", hint: "Give this session a name", icon: "pencil", run: () => setRenaming(sessionTitle() ?? "") },
                  { label: "Export as Markdown", hint: "Write the conversation to the project", icon: "export", run: () => void run("/export") },
                  { label: "Token usage", hint: "What this session has used", icon: "gauge", run: () => void run("/usage") },
                ]} />
              </Show>
              <Menu label="Workspace" icon="more" align="right" items={[
                { label: "Network", hint: "Connections and rules", icon: "globe", run: () => setNetwork(true) },
                { label: "Timeline", hint: "Every step of this session", icon: "clock", run: () => setShowTimeline(true) },
                { label: showLive() ? "Hide live desktop" : "Live desktop", hint: "Watch the isolated screen", icon: "screen", disabled: !session() || !!captcha(), run: () => setShowLive(open => !open) },
                { label: "Skill library", hint: "Skills from Eviq and your other tools", icon: "book", run: () => setSkills(true) },
                { label: "MCP servers", hint: "Connect tools", icon: "plug", disabled: busy(), run: () => setMcp(true) },
                { label: "Export workspace", hint: "Pack this session as .eviq", icon: "export", disabled: busy() || !session(), run: () => setTransfer("export") },
                { label: "Import workspace", hint: "Open a .eviq file", icon: "import", disabled: busy(), run: () => setTransfer("import") },
              ]} />
              <Show when={hostScope()} keyed>{scope => <HostAccess project={scope.project} session={scope.id} busy={busy()} />}</Show>
            </nav>
          </div>
          <div class="watermark" aria-hidden="true">eviq</div>
          <div class="timeline" ref={timeline} onScroll={() => { if (timeline) pinned = timeline.scrollHeight - timeline.scrollTop - timeline.clientHeight < 80; }}>
            <div class="thread">
              <Show when={member()}>{open => <MemberSession member={open()} log={teamLog()} back={() => setOpenMember(undefined)} />}</Show>
              <Show when={!member()}>
              <For each={messages()}>{message => message.role === "step"
                ? <Show when={steps().find(step => step.id === message.text)}>{step => <StepCard step={step()} />}</Show>
                : <article class={`message ${message.role}`}><span class="sr-only">{message.role === "user" ? "You" : "Eviq"}</span><Markdown text={message.text} /></article>}</For>
              <Show when={reply()}><article class="message assistant"><span class="sr-only">Eviq</span><Markdown text={reply()} /></article></Show>
              <Show when={teamPlan()}>{plan => <TeamPanel plan={plan()} members={teamMembers()} busy={busy()} open={id => { setOpenMember(id); pinned = true; follow(); }} />}</Show>
              </Show>
              <Show when={approval()}>{card => <div class="reveal"><div><ApprovalCard card={card()} decide={decision => void decide(decision)} /></div></div>}</Show>
            </div>
          </div>
          <div class="dock" ref={dock}>
            <Show when={home()}><p class="home-lead">{project() ? "What should we work on?" : "Open a project to begin."}</p></Show>
            <Show when={issue()}><p class="warning chat-warning" role="alert">{issue()}</p></Show>
            <Mascot state={kitchen()} typing={!!draft()} />
            <form class="composer" onSubmit={e => { e.preventDefault(); void send(); }}>
              <textarea ref={composer} aria-label="Message for Eviq" placeholder={home() ? "Ask anything, or describe what to build" : member() && busy() ? (member()!.state === "working" ? `Tell ${person(member()!.member)} something while it works` : `${fullName(member()!.member)} has finished`) : busy() ? "Tell Eviq something while it works" : "Reply to Eviq"} rows={1} value={draft()} onInput={e => { setDraft(e.currentTarget.value); fit(); }} onKeyDown={e => {
                const action = composerKey(ecosystem(), e);
                if (action === "send") { e.preventDefault(); void send(); }
                if (action === "newline") {
                  e.preventDefault();
                  e.currentTarget.setRangeText("\n", e.currentTarget.selectionStart, e.currentTarget.selectionEnd, "end");
                  setDraft(e.currentTarget.value); fit();
                }
              }} />
              <div class="compose-actions">
                <button type="button" class="icon-button" aria-label="Attach files from this project" title="Attach files from this project" disabled={!project()} onClick={() => void attach()}><Icon name="plus" /></button>
                <button type="button" class="quiet model-control" title={connected() ? `${model()} — change model` : "Connect a model"} disabled={busy()} onClick={() => setScreen("provider")}><span class="model-name">{connected() ? model() : "Connect model"}</span><Icon name="chevron" /></button>
                <button type="button" class="icon-button" aria-label="Start a team of agents" title={mode() === "plan" ? "A team changes files; leave plan mode first" : "Start a team of agents"} disabled={busy() || !project() || mode() === "plan"} onClick={() => connected() ? setPickTeam(true) : setScreen("provider")}><Icon name="team" /></button>
                <Menu label="Thinking depth" icon="spark" up={!home()} disabled={busy()} title="How hard the model thinks before it answers" items={[
                  { label: "Default", hint: "Whatever the model normally uses", icon: "spark", current: effort() === "", run: () => { setEffort(""); savePreference("eviq.effort", ""); } },
                  ...efforts.map(item => ({ label: item.label, hint: item.hint, icon: "spark" as const, current: effort() === item.value, run: () => { setEffort(item.value); savePreference("eviq.effort", item.value); } })),
                ]}>{efforts.find(item => item.value === effort())?.label ?? "Default"}</Menu>
                <Menu label="Permissions" icon={mode() === "full" ? "lock" : "shield"} up={!home()} disabled={busy()} title="What Eviq may do without asking" items={modes.map(item => ({
                  label: item.label, hint: item.hint, icon: item.value === "full" ? "lock" as const : "shield" as const, current: mode() === item.value, danger: item.value === "full",
                  run: () => item.value === "full" && mode() !== "full" ? setConfirmFull(true) : pickMode(item.value),
                }))}><span classList={{ "mode-name": true, full: mode() === "full" }}>{modes.find(item => item.value === mode())!.label}</span></Menu>
                <span class="compose-hint" role="status">{notice() || (busy() ? "" : `${ecosystem() === "claude-code" ? "Alt + Enter" : ecosystem() === "codex" ? "Ctrl + J" : "Shift + Enter"} for a new line`)}</span>
                <Show when={busy() && draft().trim()}><button class="send" type="submit" aria-label="Send note"><Icon name="send" /></button></Show>
                <Show when={busy()} fallback={<button class="send" classList={{ sent: sentPulse() }} type="submit" aria-label="Send" disabled={!draft().trim()} onAnimationEnd={() => setSentPulse(false)}><Icon name="send" /></button>}>
                  <button class="send stop" type="button" aria-label="Stop" onClick={() => void invoke("stop")}><Icon name="stop" /></button>
                </Show>
              </div>
            </form>
            <Show when={project()} fallback={<div class="meta"><button class="quiet" onClick={() => void browse()}><Icon name="folder" />Open a project</button></div>}>
              <div class="meta">
                <span title="Project"><Icon name="folder" />{name(project())}</span>
                <span classList={{ exposed: mode() === "full" }} title={mode() === "full" ? "Full access: commands run outside the sandbox" : info().isolated ? "Agent tools run in an isolated environment" : "Agent tools run on this computer"}><Icon name={mode() === "full" ? "lock" : "shield"} />{mode() === "full" ? "Not sandboxed" : info().isolated ? "Isolated" : "Local"}</span>
                <Show when={info().branch}><span title="Git branch"><Icon name="branch" />{info().branch}</span></Show>
                <span class="meta-path" title={project()}>{project()}</span>
              </div>
            </Show>
          </div>
        </section>
        <Show when={checkpoints()}>{items => <div class="scrim" onKeyDown={e => { if (e.key === "Escape") setCheckpoints(undefined); }} onClick={e => { if (e.target === e.currentTarget) setCheckpoints(undefined); }}>
          <section class="modal checkpoints" role="dialog" aria-modal="true" aria-labelledby="checkpoints-title">
            <h2 id="checkpoints-title">Checkpoints</h2>
            <Show when={items().length} fallback={<p class="dim">No checkpoints yet. Eviq saves one before every prompt and every change.</p>}>
              <ul>
                <For each={items()}>{item => <li>
                  <span class="checkpoint-n">#{item.n}</span>
                  <span class="checkpoint-label" title={item.label}>{item.label}<small>{item.prompt ? "Prompt" : "Step"} · {new Date(item.time * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}</small></span>
                  <button class="quiet" title="Restore files and conversation to this point" onClick={() => { setCheckpoints(undefined); void run(`/rewind ${item.n}`); }}>Rewind</button>
                  <button class="quiet" title="Restore only the files; keep the conversation" onClick={() => { setCheckpoints(undefined); void run(`/rewind ${item.n} code`); }}>Files only</button>
                  <button class="quiet" title="Continue from here in a new session" onClick={() => { setCheckpoints(undefined); void run(`/fork ${item.n}`); }}>Fork</button>
                </li>}</For>
              </ul>
            </Show>
            <div class="modal-actions"><button ref={el => queueMicrotask(() => el.focus())} onClick={() => setCheckpoints(undefined)}>Close</button></div>
          </section>
        </div>}</Show>
        <Show when={pickTeam()}><TeamDialog draft={draft()} close={() => setPickTeam(false)} start={(role, task) => { setPickTeam(false); setDraft(`/team ${role} ${task}`); void send(); }} /></Show>
        <Show when={renaming() !== undefined}>
          <div class="scrim" onKeyDown={e => { if (e.key === "Escape") setRenaming(undefined); }}>
            <form class="modal" role="dialog" aria-modal="true" aria-labelledby="rename-title" onSubmit={e => {
              e.preventDefault();
              const name = (renaming() ?? "").replace(/\s+/g, " ").trim();
              setRenaming(undefined);
              if (name) void run(`/name ${name}`);
            }}>
              <h2 id="rename-title">Rename session</h2>
              <input ref={el => queueMicrotask(() => { el.focus(); el.select(); })} aria-label="Session name" maxLength={80} value={renaming()} onInput={e => setRenaming(e.currentTarget.value)} />
              <div class="modal-actions"><button type="button" onClick={() => setRenaming(undefined)}>Cancel</button><button class="primary" type="submit">Rename</button></div>
            </form>
          </div>
        </Show>
        <Show when={confirmFull()}>
          <div class="scrim" onKeyDown={e => { if (e.key === "Escape") setConfirmFull(false); }}>
            <section class="modal" role="alertdialog" aria-modal="true" aria-labelledby="full-title" aria-describedby="full-text">
              <h2 id="full-title">Turn on full access?</h2>
              <p id="full-text">Eviq will run commands outside the sandbox and stop asking before it edits files, runs commands or uses the network. It can change anything your account can. Use this only in a disposable environment.</p>
              <p class="dim">This lasts until you pick another mode or quit Eviq.</p>
              <div class="modal-actions">
                <button ref={el => queueMicrotask(() => el.focus())} onClick={() => setConfirmFull(false)}>Keep asking</button>
                <button class="danger" onClick={() => { pickMode("full"); setConfirmFull(false); }}>Turn on full access</button>
              </div>
            </section>
          </div>
        </Show>
        <Show when={diffs().length > 0}>
          <aside class="review">
            <div class="pane-heading"><span>DIFF REVIEW</span><span class="count">{diffs().length}</span></div>
            <For each={diffs()}>{(diff, index) => <button classList={{ row: true, current: index() === selectedDiff() }} onClick={() => setSelectedDiff(index())}>{diff.path}</button>}</For>
            <Show when={activeDiff()}>{diff => <pre class="diff"><For each={diffLines(diff().before, diff().after)}>{line => <span class={line[0] === "+" ? "added" : line[0] === "-" ? "removed" : ""}>{line}{"\n"}</span>}</For></pre>}</Show>
          </aside>
        </Show>
      </main>
    </Show>
  </Show>;
}

type Effort = "low" | "medium" | "high" | "xhigh" | "max";
type Mode = "plan" | "ask" | "guarded" | "go" | "auto" | "full";
const efforts: { value: Effort; label: string; hint: string }[] = [
  { value: "low", label: "Low", hint: "Fastest, fewest tokens" },
  { value: "medium", label: "Medium", hint: "Balanced" },
  { value: "high", label: "High", hint: "Careful reasoning" },
  { value: "xhigh", label: "Extra high", hint: "Long, hard problems" },
  { value: "max", label: "Max", hint: "As deep as the model allows" },
];
const modes: { value: Mode; label: string; hint: string }[] = [
  { value: "plan", label: "Plan", hint: "Read only. Proposes, changes nothing" },
  { value: "ask", label: "Ask", hint: "Asks before every edit and command" },
  { value: "guarded", label: "Guarded", hint: "Edits freely, asks before commands" },
  { value: "auto", label: "Auto", hint: "Asks only for installs and network" },
  { value: "go", label: "Go", hint: "Sandboxed; asks for deletes, pushes, network" },
  { value: "full", label: "Full access", hint: "No sandbox, no questions" },
];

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
