import { getVersion } from "@tauri-apps/api/app";
import { invoke } from "@tauri-apps/api/core";
import { createRemote } from "./remote";
import { inspectPhonePage, modelsFor, type PhoneRow } from "./phone-tools";
import { listen } from "@tauri-apps/api/event";
import { ErrorBoundary, For, Index, Match, Show, Switch, createEffect, createMemo, createSignal, lazy, onCleanup, onMount } from "solid-js";
import { Portal, render } from "solid-js/web";
import { ApprovalCard, type Approval, type ApprovalDecision } from "./approval";
import { QuestionCard, type Ask } from "./question";
import { Logo } from "./brand";
import { Mascot, kitchenState } from "./cooking";
import { Elapsed, Peek, TaskList, readPlan, type Task } from "./glance";
import { Menu } from "./menu";
import HostAccess from "./host";
import { ContextMenu, menuAt, selection } from "./context";
import Page from "./page";
import Settings, { Group, Keys, Setting, Toggle } from "./settings";
import { attention, chime, type Moment } from "./notify";
import { Icon, type IconName } from "./icons";
import type { Step } from "./step";
import { WorkGroup, span, type Work } from "./work";
import { Select } from "./select";
import { approvalLabel, composerKey, ecosystemFor, workflowCommand } from "./workflow";
import type { Action } from "./timeline";
import TitleBar from "./titlebar";
import { Appearance, applyTheme, changeLook, currentLook, restoreLook, zoomBy, type Snapshot } from "./theme";
import "./look.css";
import "./style.css";
import "./polish.css";
import "./home.css";

const Markdown = lazy(() => import("./markdown"));
import { Conversation, MemberSession, ReadOnlyBar, TeamStart, logged, person, type Entry, type Member, type Plan } from "./team";
import { catalogue, describe, type Entry as Listing } from "./catalogue";
const NetworkPanel = lazy(() => import("./network"));
const McpPanel = lazy(() => import("./mcp"));
const SkillLibrary = lazy(() => import("./skills"));
const Timeline = lazy(() => import("./timeline"));
const Transfer = lazy(() => import("./transfer"));
const LivePanel = lazy(() => import("./live"));
const CaptchaLive = lazy(() => import("./captcha"));

const agents = ["Claude Code", "Codex", "Cursor", "OpenCode", "Gemini CLI", "Aider", "Cline", "Roo Code", "Copilot", "Windsurf", "Goose", "Crush", "Kilo", "Amp", "Zed", "None of these", "Surprise me"];
type Screen = "welcome" | "agents" | "provider" | "workspace";
type Provider = "local" | "anthropic" | "openai" | "custom";
/** A model and how to reach it. Never holds a key: those stay in the OS keychain. */
type Profile = { provider: Provider; model: string; base: string };
const same = (a: Profile, b: Profile) => a.provider === b.provider && a.model === b.model && a.base === b.base;
const providerNames: Record<Provider, string> = { local: "Local (Ollama)", anthropic: "Anthropic", openai: "OpenAI", custom: "Custom" };
const where = (profile: Profile) => profile.provider === "custom" ? presets.find(item => item.base && item.base === profile.base)?.name ?? profile.base.replace(/^https?:\/\//, "") : providerNames[profile.provider];
/** Services that speak the OpenAI chat API, offered as suggestions for a custom address. */
/** A coding-agent CLI found on this computer, as the core's scan reports it. */
type Found = { id: string; name: string; installed: boolean; path?: string | null; version?: string | null; status: "ready" | "signed_out" | "no_models" | "missing" | "error"; models: string[]; detail: string };
type Pick = { on: boolean; model: string };
const signIn: Record<string, string> = { "claude-code": "claude auth login", codex: "codex login", "grok-build": "grok login", pi: "pi, then /login", opencode: "opencode auth login" };
function agentState(item: Found) {
  if (item.status === "ready") return `Ready${item.version ? ` · ${item.version}` : ""} · ${item.models.length ? `${item.models.length} ${item.models.length === 1 ? "model" : "models"}` : "uses its own default model"}`;
  if (item.status === "signed_out") return `Installed, not signed in. Run ${signIn[item.id] ?? "its sign-in"} in a terminal, then rescan.`;
  if (item.status === "no_models") return "Installed, but it lists no model it can use. Set one up in it, then rescan.";
  if (item.status === "missing") return "Not installed on this computer.";
  return item.detail || "Could not be checked.";
}
type Preset = { name: string; hint: string; provider: Provider; base?: string; model?: string; doc?: string };
/** Providers offered in Settings. The first six are shown before "Show all". */
const presets: Preset[] = [
  { name: "Local (Ollama)", hint: "Runs on this computer. Nothing leaves it.", provider: "local", model: "qwen3-coder" },
  { name: "Anthropic", hint: "Claude models, with your API key", provider: "anthropic", model: "claude-sonnet-4-6" },
  { name: "OpenAI", hint: "GPT models, with your API key", provider: "openai", model: "gpt-5" },
  { name: "OpenRouter", hint: "Hundreds of models through one key", provider: "custom", base: "https://openrouter.ai/api/v1" },
  { name: "DeepSeek", hint: "DeepSeek models, with your API key", provider: "custom", base: "https://api.deepseek.com/v1", model: "deepseek-chat" },
  { name: "LM Studio", hint: "A model server on this computer", provider: "custom", base: "http://127.0.0.1:1234/v1" },
  { name: "Google Gemini", hint: "Gemini through its OpenAI-compatible API", provider: "custom", base: "https://generativelanguage.googleapis.com/v1beta/openai" },
  { name: "Groq", hint: "Fast open models, with your API key", provider: "custom", base: "https://api.groq.com/openai/v1" },
  { name: "Mistral", hint: "Mistral and Codestral models", provider: "custom", base: "https://api.mistral.ai/v1" },
  { name: "xAI", hint: "Grok models, with your API key", provider: "custom", base: "https://api.x.ai/v1" },
  { name: "Together AI", hint: "Open models, with your API key", provider: "custom", base: "https://api.together.xyz/v1" },
  { name: "Fireworks AI", hint: "Open models, with your API key", provider: "custom", base: "https://api.fireworks.ai/inference/v1" },
  { name: "Cerebras", hint: "Fast open models, with your API key", provider: "custom", base: "https://api.cerebras.ai/v1" },
  { name: "Moonshot AI", hint: "Kimi models, with your API key", provider: "custom", base: "https://api.moonshot.ai/v1" },
  { name: "NVIDIA NIM", hint: "Models hosted by NVIDIA", provider: "custom", base: "https://integrate.api.nvidia.com/v1" },
  { name: "Hugging Face", hint: "Inference providers through one token", provider: "custom", base: "https://router.huggingface.co/v1" },
  { name: "llama.cpp server", hint: "A model server on this computer", provider: "custom", base: "http://127.0.0.1:8080/v1" },
  { name: "Other OpenAI-compatible", hint: "Any server that speaks the OpenAI chat API, at an address you enter", provider: "custom", base: "" },
];
/** A saved session as the core returns it: prompts, replies, and the tool calls between them. */
type Saved = { role: "user" | "assistant"; text: string } | ({ role: "step" } & Step);
const replayed = (saved: Saved[]): Message[] => saved.map(item => item.role === "step" ? { role: "step", text: item.id } : item);
const pastSteps = (saved: Saved[]): Step[] => saved.flatMap(item => item.role === "step" ? [{ id: item.id, tool: item.tool, title: item.title, content: item.content ?? "", error: item.error }] : []);
type Session = { id: string; title: string; parent?: string | null };
/** Something Eviq started that is still running, such as a dev server, and the ports it listens on. */
type Service = { holder: number; id: number; command: string; ports: number[]; keep: boolean; reachable: boolean; started: number };
/** A side question: answered from the conversation and kept out of it. */
type Aside = { quote: string; question: string; answer: string; asked: boolean; live: boolean };
/** A `member` message marks where Eviq started a conversation with a team member; its text is the member id. */
type Message = { role: "user" | "assistant" | "step" | "thought" | "member"; text: string; at?: number; end?: number };
type Diff = { path: string; before: string; after: string };
type AgentEvent =
  | { type: "session"; id: string; context_limit: number }
  | { type: "text"; text: string }
  | { type: "aside"; on: boolean }
  | { type: "look"; changes: Record<string, unknown> }
  | { type: "services"; holder: number; items: Omit<Service, "holder">[] }
  | { type: "thinking"; text: string }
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
  | ({ type: "ask" } & Ask)
  | { type: "done" | "error" | "cancelled" };

type Checkpoint = { n: number; label: string; prompt: boolean; time: number };
const sessionCommands = new Set(["/undo", "/rewind", "/checkpoints", "/fork", "/name", "/usage", "/export"]);

function readPreference<T,>(key: string, fallback: T): T {
  try { return JSON.parse(localStorage.getItem(key) ?? "null") ?? fallback; } catch { return fallback; }
}

function savePreference(key: string, value: unknown) {
  try { localStorage.setItem(key, JSON.stringify(value)); } catch { /* storage can be disabled */ }
}

function ReportError(props: { retry: () => void; cause?: unknown }) {
  const detail = () => { const e = props.cause; return e instanceof Error ? (e.stack?.includes(e.message) ? e.stack : `${e.message}
${e.stack ?? ""}`) : String(e ?? ""); };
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
    <Show when={detail()}><details class="error-detail"><summary>What went wrong</summary><pre>{detail()}</pre><small>Shown only here; it is not part of a report.</small></details></Show>
    <Show when={preview()}>
      <div class="report-inline">
        <section class="modal" aria-labelledby="report-title">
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

/** The small copy control under a reply; it shows a check for a moment once the text is on the clipboard. */
function Copy(props: { text: () => string }) {
  const [done, setDone] = createSignal(false);
  return <button type="button" class="copy" classList={{ done: done() }} aria-label={done() ? "Copied" : "Copy reply"} title="Copy"
    onClick={() => void navigator.clipboard?.writeText(props.text()).then(() => { setDone(true); setTimeout(() => setDone(false), 1400); })}>
    <Icon name={done() ? "check" : "copy"} />
  </button>;
}

function App() {
  const [screen, setScreen] = createSignal<Screen>(readPreference("eviq.onboarded", false) ? "workspace" : "welcome");
  /** The tool shown in the main area in place of the conversation; nothing opens as a popup. */
  const [page, setPage] = createSignal<"network" | "mcp" | "skills" | "timeline" | "live" | "export" | "import" | "team" | "checkpoints" | "apps" | "appearance" | "settings">();
  const [settingsAt, setSettingsAt] = createSignal("general");
  const openSettings = (at: string) => { setSettingsAt(at); setPage("settings"); };
  const closePage = () => { setPage(undefined); queueMicrotask(() => composer?.focus()); };
  let pages: HTMLDivElement | undefined;
  const [activity, setActivity] = createSignal<Action[]>([]);
  const [choice, setChoice] = createSignal(readPreference("eviq.agent", ""));
  const ecosystem = () => ecosystemFor(choice());
  const [provider, setProvider] = createSignal<Provider>(readPreference("eviq.provider", "local"));
  const [model, setModel] = createSignal(readPreference("eviq.model", "qwen3-coder"));
  const [base, setBase] = createSignal(readPreference("eviq.base", ""));
  const [active, setActive] = createSignal<Profile>({ provider: provider(), model: model(), base: base() });
  // A connection made before connections were listed is still the first one in the list.
  const [profiles, setProfiles] = createSignal<Profile[]>(readPreference("eviq.profiles", readPreference("eviq.connected", false) ? [active()] : []));
  const [sounds, setSounds] = createSignal<Record<Moment, boolean>>(readPreference("eviq.sounds", { done: readPreference("eviq.sound", false), approval: readPreference("eviq.sound", false), error: false }));
  const hear = (moment: Moment, on: boolean) => { setSounds(old => ({ ...old, [moment]: on })); savePreference("eviq.sounds", sounds()); if (on) chime(moment); };
  const [flash, setFlash] = createSignal(readPreference("eviq.flash", true));
  /** Tells someone who has looked away that a turn ended or is waiting on them. */
  const nudge = (moment: Moment) => { if (sounds()[moment]) chime(moment); if (flash()) attention(); };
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
    return page() === "live" && id && project() ? { id, project: project() } : undefined;
  });
  const hostScope = createMemo(() => {
    const id = session();
    return id && project() ? { id, project: project() } : undefined;
  });
  const [messages, setMessages] = createSignal<Message[]>([]);
  const [reply, setReply] = createSignal("");
  const [aside, setAside] = createSignal<Aside>();
  let asideBox: HTMLInputElement | undefined;
  /** The panel beside the conversation holds tabs: the side chat, the changes, the agent's screen. */
  type Tab = "side" | "changes" | "screen" | "running";
  /** The look before Eviq last changed it, kept until the user keeps or undoes the change. */
  const [lookBefore, setLookBefore] = createSignal<{ before: Snapshot; what: string }>();
  const [services, setServices] = createSignal<Service[]>([]);
  const [runningShut, setRunningShut] = createSignal(false);
  const [tab, setTab] = createSignal<Tab>();
  const [screenOpen, setScreenOpen] = createSignal(false);
  const [changesShut, setChangesShut] = createSignal(0);
  const [panelShut, setPanelShut] = createSignal(false);
  const [steps, setSteps] = createSignal<Step[]>([]);
  const [tasks, setTasks] = createSignal<Task[]>([]);
  /** Messages held back until Eviq finishes what it is doing. */
  const [queue, setQueue] = createSignal<string[]>([]);
  const [diffs, setDiffs] = createSignal<Diff[]>([]);
  const [selectedDiff, setSelectedDiff] = createSignal(0);
  const [approval, setApproval] = createSignal<Approval>();
  const [question, setQuestion] = createSignal<Ask>();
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
  /** Each turn's core numbers its members from zero, so ids are kept apart per turn. */
  let teamRun = 0, mainScroll = 0;
  /** Back from a member's conversation to where you were in the main one. */
  function leaveMember() { setOpenMember(undefined); requestAnimationFrame(() => timeline?.scrollTo({ top: mainScroll })); }

  const calm = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  const home = () => messages().length === 0 && !busy() && !session();
  const shownSessions = createMemo(() => {
    const words = query().trim().toLowerCase().split(/\s+/).filter(Boolean);
    const found = sessions().filter(item => words.every(word => (item.title || item.id).toLowerCase().includes(word)));
    // A sub-session sits right under the session it was opened from.
    const known = new Set(found.map(item => item.id));
    const under = (id: string, depth: number): (Session & { depth: number })[] =>
      depth > 8 ? [] : found.filter(item => item.parent === id).flatMap(item => [{ ...item, depth }, ...under(item.id, depth + 1)]);
    return found.filter(item => !item.parent || !known.has(item.parent)).flatMap(item => [{ ...item, depth: 0 }, ...under(item.id, 1)]);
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
  const [teamLog, setTeamLog] = createSignal<Entry[]>([]);
  const [openMember, setOpenMember] = createSignal<number>();
  /** Finished turns whose work you unfolded, by the index of their first block. */
  const [openTurns, setOpenTurns] = createSignal<ReadonlySet<number>>(new Set<number>());
  const member = () => teamMembers().find(item => item.id === openMember());
  let reload: { prompt: string | null } | undefined;
  let quiet = false;
  const [confirmFull, setConfirmFull] = createSignal(false);
  function rename(save: boolean) {
    const name = (renaming() ?? "").replace(/\s+/g, " ").trim();
    if (renaming() === undefined) return;
    setRenaming(undefined);
    if (save && name && name !== sessionTitle()) void run(`/name ${name}`);
  }
  /** The mode to return to when leaving plan mode, and whether the last turn ended on a plan to carry out. */
  let beforePlan: Mode = "ask";
  const [planned, setPlanned] = createSignal(false);
  const togglePlan = () => { if (mode() === "plan") pickMode(beforePlan); else { beforePlan = mode() === "full" ? "ask" : mode(); pickMode("plan"); } };
  const runPlan = () => { pickMode(beforePlan); setPlanned(false); setDraft("Carry out the plan above."); void send(); };
  const pickEffort = (value: Effort | "") => { setEffort(value); savePreference("eviq.effort", value); };
  const depthName = () => efforts.find(item => item.value === effort())?.label ?? "Default";
  const pickMode = (value: Mode) => { setMode(value); savePreference("eviq.mode", value); };
  const [folded, setFolded] = createSignal(readPreference("eviq.sidebar.folded", false));
  const fold = () => { setFolded(value => !value); savePreference("eviq.sidebar.folded", folded()); };
  const kitchen = () => !busy() && !done() ? undefined : kitchenState({
    approval: !!approval() || !!question(), done: done() && !busy(), failed: !busy() && !!issue(), streaming: !!reply(),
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
  const tabs = createMemo(() => [
    ...(aside() ? [{ id: "side" as const, label: "Side chat", icon: "spark" as const }] : []),
    ...(diffs().length > changesShut() ? [{ id: "changes" as const, label: "Changes", icon: "pencil" as const }] : []),
    ...(screenOpen() && session() ? [{ id: "screen" as const, label: "Screen", icon: "screen" as const }] : []),
    ...(services().length > 0 && !runningShut() ? [{ id: "running" as const, label: "Running", icon: "globe" as const }] : []),
  ]);
  const shownTab = () => tabs().find(item => item.id === tab())?.id ?? tabs()[0]?.id;
  const panel = () => tabs().length > 0 && !panelShut() && !page();
  const openTab = (id: Tab) => { setPanelShut(false); setTab(id); };
  const shutTab = (id: Tab) => {
    if (id === "side") setAside(undefined);
    if (id === "changes") setChangesShut(diffs().length);
    if (id === "screen") setScreenOpen(false);
    if (id === "running") setRunningShut(true);
  };

  createEffect(() => {
    const selected = provider();
    setLegacyKey(false);
    setMigrateKey(false);
    if ((screen() !== "provider" && page() !== "settings") || selected === "local" || selected === "custom") return;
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
    setCheckpoints(undefined);
    glide(() => {
      setSession(undefined); setOpenTurns(new Set<number>()); setMessages([]); setReply(""); setAside(undefined); setSteps([]); setTasks([]); setQueue([]); setDiffs([]); setSelectedDiff(0); setActivity([]);
      setApproval(undefined); setQuestion(undefined); setTeamPlan(undefined); setTeamMembers([]); setTeamLog([]); setOpenMember(undefined); setContext(0); setContextLimit(0); setIssue(""); setDone(false);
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
      const history = await invoke<{ messages: Saved[]; actions: Action[] }>("session_data", { project: target, session: id });
      if (target !== project() || id !== session() || busy()) return;
      glide(() => { setMessages(replayed(history.messages)); setSteps(pastSteps(history.messages)); setActivity(history.actions); setTasks([]); setQueue([]); setDiffs([]); setSelectedDiff(0); setDone(false); });
      if (prompt && !draft()) { setDraft(prompt); fit(); composer?.focus(); }
    } catch (err) { setIssue(String(err)); }
  }

  async function loadSession(id: string) {
    if (busy()) return;
    const target = project();
    clearTurn();
    setSession(id);
    try {
      const history = await invoke<{ messages: Saved[]; actions: Action[] }>("session_data", { project: target, session: id });
      if (target === project() && id === session() && !busy()) {
        setMessages(replayed(history.messages));
        setSteps(pastSteps(history.messages));
        setActivity(history.actions);
        pinned = true;
        follow();
      }
    } catch (err) { setIssue(String(err)); }
  }

  const endThought = () => setMessages(old => {
    const last = old.at(-1);
    return last?.role === "thought" && !last.end ? [...old.slice(0, -1), { ...last, end: Date.now() }] : old;
  });
  /** The conversation as shown: what Eviq did between two replies is one folded group, not a row per step. */
  const blocks = createMemo(() => {
    type Block = ({ role: "user" | "assistant"; text: string } | { role: "work"; items: Work[] } | { role: "member"; id: number }) & { fold?: number };
    const out: Block[] = [];
    for (const message of messages()) {
      if (message.role === "user" || message.role === "assistant") { out.push({ role: message.role, text: message.text }); continue; }
      if (message.role === "member") { out.push({ role: "member", id: Number(message.text) }); continue; }
      const step = message.role === "step" ? steps().find(item => item.id === message.text) : undefined;
      const item: Work | undefined = message.role === "thought" ? { kind: "thought", text: message.text, at: message.at ?? 0, end: message.end } : step ? { kind: "step", step } : undefined;
      if (!item) continue;
      const last = out.at(-1);
      if (last?.role === "work") last.items.push(item); else out.push({ role: "work", items: [item] });
    }
    // A finished turn shows its reply; everything before the reply folds under one "Worked for …" line. Team conversations stay in view.
    const shown: (Block | { role: "turn"; key: number; ms?: number; fold?: undefined })[] = [];
    for (let i = 0; i < out.length;) {
      if (out[i].role !== "user") { shown.push(out[i++]); continue; }
      shown.push(out[i++]);
      let end = i;
      while (end < out.length && out[end].role !== "user") end++;
      const reply = out.slice(i, end).map(block => block.role).lastIndexOf("assistant");
      const inner = reply < 0 ? [] : out.slice(i, i + reply);
      const work = inner.flatMap(block => block.role === "work" ? [block] : []);
      if ((end < out.length || !busy()) && work.length && (work.length > 1 || inner.some(block => block.role === "assistant"))) {
        const first = work[0].items[0], last = work.at(-1)!.items.at(-1)!;
        const from = first.kind === "thought" ? first.at : first.step.at, to = last.kind === "thought" ? last.end : last.step.end;
        shown.push({ role: "turn", key: i, ms: from && to ? to - from : undefined });
        for (const block of inner) shown.push(block.role === "member" ? block : { ...block, fold: i });
        i += inner.length;
      }
      while (i < end) shown.push(out[i++]);
    }
    return shown;
  });

  /** Whether the block at `index` is the reply that ends a finished turn: only that one carries the copy control. */
  const closes = (index: number) => {
    const next = blocks()[index + 1];
    return next ? next.role === "user" : !busy();
  };

  function agentEvent(event: AgentEvent) {
    switch (event.type) {
      case "session": setSession(event.id); setContextLimit(event.context_limit); break;
      case "context": setContext(event.tokens); break;
      case "notice": setNotice(event.text); break;
      case "reload": reload = event; break;
      case "checkpoints":
        setCheckpoints(event.items);
        if (!phoneCheckpoints) setPage("checkpoints");
        break;
      case "team_plan": setTeamPlan(event); follow(); break;
      case "undelivered":
        if (!draft()) { setDraft(event.notes.map(note => note.text).join("\n")); fit(); }
        setNotice("Eviq finished before reading your note. It is back in the box.");
        break;
      case "team_log": { const entry = { ...event, id: teamRun * 100_000 + event.id }; setTeamLog(old => logged(old, entry)); if (openMember() === entry.id) follow(); break; }
      case "team": {
        const id = teamRun * 100_000 + event.id, known = teamMembers().find(item => item.id === id), at = Date.now();
        const next: Member = { ...event, id, started: known?.started ?? at, ended: event.state === "working" ? undefined : known?.ended ?? at };
        setTeamMembers(old => known ? old.map(item => item.id === id ? next : item) : [...old, next]);
        if (!known) { setMessages(old => [...old, { role: "member", text: String(id) }]); follow(); }
        break;
      }
      case "captcha_start": setPage(undefined); setCaptcha(event); break;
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
        endThought();
        setReply("");
        if (event.text) {
          const text = event.text;
          setMessages(old => [...old, { role: "assistant", text }]);
        }
        follow();
        break;
      case "thinking":
        setMessages(old => {
          const last = old.at(-1);
          return last?.role === "thought" && !last.end ? [...old.slice(0, -1), { ...last, text: last.text + event.text }] : [...old, { role: "thought", text: event.text, at: Date.now() }];
        });
        follow();
        break;
      case "services": {
        const fresh = event.items.filter(item => !services().some(old => old.holder === event.holder && old.id === item.id));
        setServices(old => [...old.filter(item => item.holder !== event.holder), ...event.items.map(item => ({ ...item, holder: event.holder, started: Date.now() - item.started * 1000 }))]);
        if (fresh.some(item => item.keep)) { setRunningShut(false); if (!tabs().some(item => item.id === tab())) setTab("running"); }
        break;
      }
      case "look": {
        const before = changeLook(event.changes);
        setLookBefore(old => ({ before: old?.before ?? before, what: Object.entries(event.changes).map(([key, value]) => value === true ? key : `${key} ${value}`).join(", ") }));
        break;
      }
      case "aside": setAside(old => old && { ...old, live: event.on }); break;
      case "text":
        if (aside()?.live) { setAside(old => old && { ...old, answer: old.answer + event.text }); break; }
        endThought();
        setReply(old => old + event.text);
        follow();
        break;
      case "call":
        endThought();
        setSteps(old => [...old, { id: event.id, tool: event.tool, title: event.title, at: Date.now() }]);
        setMessages(old => [...old, { role: "step", text: event.id }]);
        follow();
        break;
      case "result": {
        setSteps(old => old.map(step => step.id === event.id ? { ...step, ...event.outcome, end: Date.now() } : step));
        if (!event.outcome.error && steps().find(step => step.id === event.id)?.tool === "plan") setTasks(readPlan(event.outcome.content));
        const change = event.outcome.diff;
        if (change) setDiffs(old => [...old.filter(item => item.path !== change.path), change]);
        break;
      }
      case "approval":
        setApproval(event);
        nudge("approval");
        follow(true);
        break;
      case "ask":
        setQuestion({ id: event.id, questions: event.questions.map(q => ({ question: q.question, options: q.options ?? [], multiple: !!q.multiple })) });
        nudge("approval");
        follow(true);
        break;
      case "error":
      case "done":
      case "cancelled":
        phoneCheckpoints = false;
        if (event.type === "error") setFailed(true);
        if (event.type !== "cancelled" && !quiet) nudge(event.type === "done" ? "done" : "error");
        setTeamLog(old => old.map(item => item.pending ? { ...item, pending: false, lost: true } : item));
        setPlanned(event.type === "done" && !quiet && mode() === "plan");
        setDone(event.type === "done" && !quiet); quiet = false; setBusy(false); setReply(""); setApproval(undefined); setQuestion(undefined); setCaptcha(undefined); void listSessions(project());
        if (reload) { void refresh(reload.prompt); reload = undefined; }
        else if (event.type === "done" && queue().length > 0) { const next = queue()[0]; setQueue(old => old.slice(1)); queueMicrotask(() => void send(next)); }
        break;
    }
  }

  onMount(() => {
    const keys = (e: KeyboardEvent) => {
      if (e.key === "Escape" && openMember() !== undefined && !page() && !e.defaultPrevented) { leaveMember(); return; }
      if ((e.ctrlKey || e.metaKey) && !e.altKey && !e.shiftKey && e.key.toLowerCase() === "b" && screen() === "workspace") { e.preventDefault(); fold(); }
      const step = (e.ctrlKey || e.metaKey) && !e.altKey ? ({ "=": 1, "+": 1, "-": -1, "_": -1, "0": 0 } as const)[e.key] : undefined;
      if (step !== undefined) { e.preventDefault(); zoomBy(step); }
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

  /** Brings back the last working connection at launch. The key, if any, comes from the OS keychain; a failure just leaves the model unconnected. */
  const restored = readPreference("eviq.connected", false)
    ? invoke("connect", { connection: { provider: provider(), model: model().trim(), key: "", base: base().trim() }, remember: false, migrate: false })
      .then(() => { setConnected(true); }, () => {})
    : Promise.resolve();

  /** The fields that name a model and how to reach it, shared by first-run setup and Settings. */
  const providerFields = (pick = true) => <>
          <Show when={pick}><div class="provider-field"><span>Provider</span><Select<Provider> label="Provider" value={provider()} disabled={testing()} options={[
            { value: "local", label: "Local (Ollama)" }, { value: "anthropic", label: "Anthropic" }, { value: "openai", label: "OpenAI" }, { value: "custom", label: "Custom (OpenAI-compatible)" },
          ]} onChange={selected => {
            setProvider(selected); setKey(""); setProviderIssue("");
            setModel(selected === "local" ? "qwen3-coder" : selected === "anthropic" ? "claude-sonnet-4-6" : selected === "openai" ? "gpt-5" : "");
          }} /></div></Show>
          <Show when={provider() === "custom"}>
            <label>API address<input required type="url" list="eviq-services" disabled={testing()} value={base()} onInput={e => setBase(e.currentTarget.value)} placeholder="https://openrouter.ai/api/v1" spellcheck={false} /></label>
            <datalist id="eviq-services"><For each={presets.filter(item => item.base)}>{item => <option value={item.base}>{item.name}</option>}</For></datalist>
            <p class="hint">Any server that speaks the OpenAI chat API, such as OpenRouter, LM Studio, vLLM or llama.cpp. Plain http is accepted only for this computer or a private network address.</p>
          </Show>
          {(loadDirectory(), null)}<label>Model<input required list="eviq-models" disabled={testing()} placeholder={provider() === "custom" ? "The model ID the provider lists" : undefined} value={model()} onInput={e => setModel(e.currentTarget.value)} spellcheck={false} /></label>
          <datalist id="eviq-models"><For each={choices()}>{item => <option value={item.id}>{item.name}</option>}</For></datalist>
          <Show when={chosen()}>{item => <p class="hint">{item().name}: {describe(item())}</p>}</Show>
          <Show when={provider() !== "local"} fallback={<p class="hint">Tests the local model service at 127.0.0.1:11434.</p>}>
            <label>API key<input type="password" disabled={testing() || migrateKey()} value={key()} onInput={e => setKey(e.currentTarget.value)} autocomplete="off" spellcheck={false} /></label>
            <p class="hint">{provider() === "custom" ? "Leave blank if the server needs no key, or to use the key saved for this address. " : "Leave blank to use the key saved for this provider. "}Keys are never saved in desktop preferences or included in reports.</p>
            <label class="check"><input type="checkbox" checked={rememberKey()} disabled={testing()} onChange={e => {
              setRememberKey(e.currentTarget.checked);
              if (!e.currentTarget.checked) setMigrateKey(false);
            }} /> Save this key in the OS keychain after testing</label>
            <Show when={legacyKey()}>
              <label class="check"><input type="checkbox" checked={migrateKey()} disabled={testing() || !rememberKey() || !!key()} onChange={e => setMigrateKey(e.currentTarget.checked)} /> Move the existing Eviq CLI key into the OS keychain</label>
              <p class="hint">After testing and saving, Eviq removes this provider’s plaintext CLI key. The CLI will then need an environment key or a separate login.</p>
            </Show>
            <button type="button" class="forget" disabled={testing()} onClick={() => void forgetKey()}>Forget saved key</button>
          </Show>
  </>;

  async function connect() {
    if (testing()) return;
    setTesting(true);
    setProviderIssue("");
    try {
      await invoke("connect", {
        connection: { provider: provider(), model: model().trim(), key: key(), base: base().trim() },
        remember: rememberKey(),
        migrate: migrateKey(),
      });
      const now: Profile = { provider: provider(), model: model().trim(), base: provider() === "custom" ? base().trim().replace(/\/+$/, "") : "" };
      setConnected(true);
      setActive(now);
      setProfiles(list => [now, ...list.filter(item => !same(item, now))].slice(0, 12));
      savePreference("eviq.profiles", profiles());
      savePreference("eviq.provider", now.provider);
      savePreference("eviq.model", now.model);
      savePreference("eviq.base", now.base);
      savePreference("eviq.connected", true);
      setKey("");
      finishSetup();
    } catch (err) { setProviderIssue(String(err)); }
    finally { setTesting(false); }
  }

  const [connecting, setConnecting] = createSignal<Preset>();
  const [allProviders, setAllProviders] = createSignal(false);
  const [directory, setDirectory] = createSignal<Listing[]>([]);
  const loadDirectory = () => { if (!directory().length) void catalogue().then(setDirectory).catch(() => {}); };
  const [providerQuery, setProviderQuery] = createSignal("");
  const [modelQuery, setModelQuery] = createSignal("");
  /** Models shown in the model menu besides the ones already connected. */
  const [menuModels, setMenuModels] = createSignal<Profile[]>(readPreference<Profile[]>("eviq.menuModels", []));
  const pin = (item: Profile, on: boolean) => {
    const next = [...menuModels().filter(one => !same(one, item)), ...(on ? [item] : [])];
    setMenuModels(next); savePreference("eviq.menuModels", next);
  };
  const listingFor = (kind: Provider, address: string) => directory().find(item => item.kind === kind && (kind !== "custom" || item.api === address.trim().replace(/\/+$/, "")));
  const presetOf = (item: Listing): Preset => ({
    name: item.name, hint: item.local ? "A model server on this computer" : `${item.models.length} ${item.models.length === 1 ? "model" : "models"}, with your API key`,
    provider: item.kind, base: item.kind === "custom" ? item.api : undefined, model: item.models[0]?.id, doc: item.doc,
  });
  const listed = () => { const words = providerQuery().trim().toLowerCase(); return directory().filter(item => !words || `${item.name} ${item.id}`.toLowerCase().includes(words)); };
  const choices = () => listingFor(provider(), base())?.models ?? [];
  const chosen = () => choices().find(item => item.id === model().trim());
  const [ensembleOn, setEnsembleOn] = createSignal(readPreference("eviq.ensemble", false));
  const [picks, setPicks] = createSignal<Record<string, Pick>>(readPreference<Record<string, Pick>>("eviq.ensemble.agents", {}));
  const [found, setFound] = createSignal<Found[]>();
  const [scanning, setScanning] = createSignal(false);
  const [scanIssue, setScanIssue] = createSignal("");
  const pickAgent = (id: string, change: Partial<Pick>) => {
    const next = { ...picks(), [id]: { ...(picks()[id] ?? { on: false, model: "" }), ...change } };
    setPicks(next); savePreference("eviq.ensemble.agents", next);
  };
  async function scanAgents() {
    setScanning(true); setScanIssue("");
    try {
      const list = await invoke<Found[]>("ensemble_scan");
      setFound(list);
      for (const item of list) if (!picks()[item.id] && item.status === "ready") pickAgent(item.id, { on: true });
    } catch (err) { setScanIssue(String(err)); }
    finally { setScanning(false); }
  }
  /** The agents Eviq may hand jobs to, as the core reads them; null while Ensemble is off. */
  const ensembleSpec = () => {
    if (!ensembleOn()) return null;
    const ready = (id: string) => !found() || found()!.some(item => item.id === id && item.status === "ready");
    const list = Object.entries(picks()).filter(([id, pick]) => pick.on && ready(id)).map(([id, pick]) => ({ id, model: pick.model || null }));
    return list.length ? JSON.stringify(list) : null;
  };
  /** One entry per connected provider and address. */
  const sources = () => profiles().filter((item, at, list) => list.findIndex(one => one.provider === item.provider && one.base === item.base) === at);
  const [version, setVersion] = createSignal("");
  void getVersion().then(setVersion).catch(() => {});
  /** Opens the connect dialog for one provider, filled in from what was used with it before. */
  function openConnect(preset: Preset) {
    if (testing() || busy()) return;
    const base = preset.base ?? "";
    setProvider(preset.provider); setBase(base);
    setModel(profiles().find(item => item.provider === preset.provider && item.base === base)?.model ?? preset.model ?? "");
    setKey(""); setRememberKey(preset.provider !== "local"); setMigrateKey(false); setProviderIssue("");
    setConnecting(preset);
  }
  const shutConnect = () => { if (testing()) return; setConnecting(); setProviderIssue(""); setKey(""); setProvider(active().provider); setModel(active().model); setBase(active().base); };
  const connectDialog = () => <Portal><Show when={connecting()}>{preset =>
    <div class="dialog-scrim provider" onPointerDown={e => { if (e.target === e.currentTarget) shutConnect(); }}>
      <form class="dialog" role="dialog" aria-modal="true" aria-labelledby="connect-title"
        ref={el => queueMicrotask(() => el.querySelector<HTMLInputElement>("input:not([disabled]):not([type=checkbox])")?.focus())}
        onKeyDown={e => { if (e.key === "Escape" && !e.defaultPrevented) { e.preventDefault(); e.stopPropagation(); shutConnect(); } }}
        onSubmit={e => { e.preventDefault(); void connect().then(() => { if (!providerIssue()) setConnecting(); }); }}>
        <header><h2 id="connect-title">Connect {preset().name}</h2><button type="button" aria-label="Close" disabled={testing()} onClick={shutConnect}>×</button></header>
        <p class="hint">{preset().hint}.</p>
        {providerFields(false)}
        <Show when={providerIssue()}><p class="warning" role="alert">{providerIssue()}</p></Show>
        <div class="actions"><button type="button" disabled={testing()} onClick={shutConnect}>Cancel</button><button type="submit" class="primary" disabled={testing()}>{testing() ? "Testing…" : "Connect"}</button></div>
      </form>
    </div>
  }</Show></Portal>;

  /** Switches to a saved connection, using the key the keychain holds for it. */
  async function useProfile(profile: Profile) {
    if (testing() || busy()) return;
    setProvider(profile.provider);
    setModel(profile.model);
    setBase(profile.base);
    setKey("");
    setRememberKey(false);
    setMigrateKey(false);
    await connect();
    if (providerIssue()) openSettings("providers");
  }

  function dropProfile(profile: Profile) {
    setProfiles(list => list.filter(item => !same(item, profile)));
    savePreference("eviq.profiles", profiles());
  }

  async function forgetKey() {
    if (testing()) return;
    setTesting(true);
    setProviderIssue("");
    try {
      await invoke("forget_key", { provider: provider(), base: base() });
      setKey("");
      if (provider() === active().provider && (provider() !== "custom" || base().trim().replace(/\/+$/, "") === active().base)) { setConnected(false); savePreference("eviq.connected", false); }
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

  const quote = (text: string) => {
    setDraft(old => `${old ? `${old.trimEnd()}\n\n` : ""}${text.split("\n").map(line => `> ${line}`).join("\n")}\n\n`);
    fit(); composer?.focus();
  };
  const openAside = (text = "") => { openTab("side"); setAside({ quote: text, question: "", answer: "", asked: false, live: false }); queueMicrotask(() => asideBox?.focus()); };
  async function askAside() {
    const now = aside();
    const question = now?.question.trim();
    if (!now || !question || busy()) return;
    if (!session()) { setNotice("A side chat needs a conversation to draw on. Send a message first."); return; }
    const flat = (text: string) => text.split(/\s+/).join(" ");
    setAside({ ...now, asked: true, answer: "", live: true });
    await run(`/btw ${now.quote ? `About this passage: "${flat(now.quote).slice(0, 4000)}" ` : ""}${flat(question)}`);
  }
  selection.items = picked => [
    { label: "Quote in reply", icon: "pencil", run: () => quote(picked) },
    { label: "Ask on the side", icon: "spark", run: () => openAside(picked) },
  ];

  /** While Eviq works, what you type reaches it at its next step. Members hear only from Eviq. */
  async function interject() {
    const text = draft().trim();
    if (!text) return;
    try {
      await invoke("steer", { member: null, text });
      setDraft(""); fit(); setNotice("");
      setMessages(old => [...old, { role: "user", text }]);
      pinned = true; follow();
    } catch (error) { setNotice(String(error)); }
  }

  const sendLater = () => {
    const text = draft().trim();
    if (!text) return;
    setQueue(old => [...old, text]); setDraft(""); fit(); composer?.focus();
  };

  /** Sends the draft, or `held`: a queued message whose turn has come, which leaves the draft alone. */
  async function send(held?: string) {
    if (busy()) { await interject(); return; }
    const prompt = (held ?? draft()).trim();
    if (!prompt) return;
    setPlanned(false);
    if (session() && !prompt.includes("\n") && sessionCommands.has(prompt.split(/\s+/)[0])) { if (held === undefined) setDraft(""); fit(); await run(prompt); return; }
    const command = workflowCommand(ecosystem(), prompt);
    if (command) {
      if (held === undefined) setDraft("");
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
    await restored;
    if (!connected()) { setScreen("provider"); return; }
    if (held === undefined) { liftDraft(prompt); setSentPulse(true); }
    glide(() => {
      if (held === undefined) setDraft("");
      setBusy(true); setIssue(""); setReply(""); setDone(false); setNotice(""); setTeamPlan(undefined); setOpenMember(undefined); teamRun++;
      if (ecosystem() !== "claude-code" || prompt !== "/compact") setMessages(old => [...old, { role: "user", text: prompt }]);
      fit();
    });
    pinned = true;
    follow(true);
    try { await invoke("send_prompt", { project: project(), session: session(), prompt, ecosystem: ecosystem(), mode: mode(), effort: effort() || null, look: currentLook(), ensemble: ensembleSpec() }); }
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

  async function answer(answers: string[] | null) {
    const id = question()?.id;
    if (id === undefined) return;
    try {
      await invoke("respond", { decision: answers ? { id, answers } : { id, skip: true } });
      if (question()?.id === id) setQuestion(undefined);
    } catch (err) { setIssue(String(err)); }
  }

  // Invalidate delayed actions on every turn, approval or session transition.
  let phoneRevision = 0;
  let phoneCheckpoints = false;
  const phoneProfiles = createMemo(() => [...profiles(), ...menuModels().filter(one => !profiles().some(item => same(item, one)))].slice(0, 40));
  const phoneAgents = createMemo(() => (found() ?? []).filter(item => item.status === "ready").map(item => ({
    id: item.id, name: item.name, enabled: !!picks()[item.id]?.on, model: picks()[item.id]?.model ?? "",
    models: item.models.slice(0, 100).filter(model => model.length < 160),
  })));
  const phoneModes = modes.filter(item => item.value !== "full");
  const phoneScope = createMemo(() => {
    project(); session(); busy(); approval(); mode(); model(); connected(); failed();
    effort(); phoneProfiles(); queue(); checkpoints(); ensembleOn(); phoneAgents(); testing(); active();
    return String(++phoneRevision);
  });
  const remote = createRemote({
    project,
    snapshot: () => {
      let remaining = 90000;
      const chat = messages().slice(-160).reverse().flatMap(item => {
        if (remaining <= 0 || (item.role !== "user" && item.role !== "assistant")) return [];
        const text = item.text.slice(-remaining);
        remaining -= text.length;
        return [{ role: item.role, text }];
      }).reverse();
      const card = approval();
      const approvalFits = card && JSON.stringify(card).length < 48000;
      return {
        scope: phoneScope(), project: name(project()), session: session() ?? "", title: sessionTitle().slice(0, 160),
        sessions: sessions().slice(0, 100).map(s => ({ id: s.id, title: (s.title || s.id).slice(0, 120) })),
        model: active().model, mode: mode(), busy: busy(), chat, reply: reply().slice(-48000),
        controls: {
          branch: info().branch ?? "", context: context(), limit: contextLimit(), notice: notice().slice(0, 600),
          profiles: phoneProfiles().map((item, index) => ({
            title: item.model.slice(0, 160), detail: item.provider === "custom" ? "Custom" : providerNames[item.provider],
            value: String(index), selected: same(item, active()),
          })),
          modes: phoneModes, efforts, effort: effort(), ensemble: ensembleOn(), agents: phoneAgents(),
          queue: queue().slice(0, 30).map(item => item.slice(0, 500)),
          members: teamMembers().slice(0, 20).map(item => ({ ...item, detail: item.detail.slice(0, 500) })),
          tasks: tasks().slice(0, 60).map(item => ({ ...item, text: item.text.slice(0, 300) })),
          changes: diffs().slice(-60).map(item => item.path.slice(-300)),
          checkpoints: checkpoints()?.map(item => ({ ...item, label: item.label.slice(0, 160) })),
          aside: aside()?.answer.slice(-12000) ?? "", planned: planned(),
        },
        steps: steps().slice(-24).map(s => ({ title: s.title.slice(0, 240), done: s.content !== undefined, error: !!s.error })),
        approval: approvalFits ? card : null,
        issue: failed() ? "Check Eviq on your computer." : !connected() ? "Connect a model on your computer." :
          card && !approvalFits ? "Review this large request on your computer." :
          captcha() ? "Complete verification on your computer." : issue().slice(0, 600),
      };
    },
    perform: async cmd => {
      if (cmd.scope !== phoneScope() || failed()) throw "The conversation changed. Try again.";
      if (cmd.type === "stop" && busy()) return invoke<void>("stop");
      if (approval() && (cmd.type === "deny" || cmd.type === "once")) return decide(cmd.type);
      if (approval()?.remember && cmd.type === "session") return decide("session");
      const text = typeof cmd.text === "string" ? cmd.text.trim() : "";
      if (cmd.type === "inspect") {
        if (text === "changes") return diffs().slice(-60).reverse().map(item => ({
          title: item.path, body: diffLines(item.before, item.after).join("\n"),
        }));
        return inspectPhonePage(text, project(), session(), steps(), activity(), teamLog());
      }
      if (cmd.type === "files") {
        return invoke<PhoneRow[]>("project_entries", { project: project(), folder: cmd.text ?? "" });
      }
      if (cmd.type === "first" || cmd.type === "remove") {
        const index = Number(text);
        if (!Number.isInteger(index) || !queue()[index]) throw "The queue changed.";
        const next = queue().slice();
        const [item] = next.splice(index, 1);
        if (cmd.type === "first") next.unshift(item);
        setQueue(next);
        return;
      }
      if (testing() || connecting() || screen() !== "workspace") throw "Finish connecting on your computer.";
      if (busy()) {
        if (cmd.type === "later" && text && !text.startsWith("/") && mode() !== "full" && queue().length < 30) {
          setQueue(old => [...old, text]);
          return;
        }
        if (cmd.type !== "steer" || !text || approval() || new TextEncoder().encode(text).length > 12000)
          throw "Wait for the current step to finish.";
        await invoke("steer", { member: null, text });
        setMessages(old => [...old, { role: "user", text }]);
        follow();
        return;
      }
      if (cmd.type === "new") return clearTurn();
      if (cmd.type === "open" && sessions().some(s => s.id === text)) return loadSession(text);
      if (cmd.type === "mode") {
        const option = phoneModes.find(item => item.value === text);
        if (!option) throw "Choose a supported mode.";
        pickMode(option.value);
        return;
      }
      if (cmd.type === "effort") {
        const option = efforts.find(item => item.value === text);
        if (!option && text) throw "Choose a supported thinking depth.";
        pickEffort(option?.value ?? "");
        return;
      }
      if (cmd.type === "model" || cmd.type === "catalogue") {
        const [index, ...parts] = text.split("\n");
        const profile = phoneProfiles()[Number(index)];
        if (!profile) throw "Choose a saved connection.";
        if (cmd.type === "catalogue") return modelsFor(profile);
        const model = parts.join("\n") || profile.model;
        if (model !== profile.model && !(await modelsFor(profile)).some(item => item.value === model))
          throw "Choose a listed model.";
        if (cmd.scope !== phoneScope()) throw "The conversation changed.";
        await useProfile({ ...profile, model });
        if (providerIssue()) throw "Connection failed. Check the saved provider on your computer.";
        return;
      }
      if (cmd.type === "scan") {
        await scanAgents();
        if (scanIssue()) throw "Could not scan agents.";
        return;
      }
      if (cmd.type === "ensemble" && ["on", "off"].includes(text)) {
        setEnsembleOn(text === "on");
        savePreference("eviq.ensemble", ensembleOn());
        return;
      }
      if (cmd.type === "agent") {
        const [id, setting, model] = text.split("\n");
        const agent = phoneAgents().find(item => item.id === id);
        if (!agent) throw "Scan for agents again.";
        if (setting === "model" && (!model || agent.models.includes(model))) pickAgent(id, { model: model ?? "" });
        else if (setting === "on" || setting === "off") pickAgent(id, { on: setting === "on" });
        else throw "Invalid agent setting.";
        return;
      }
      if (cmd.type === "sessionCommand" && session()) {
        if (["usage", "export", "sub", "fork", "undo", "checkpoints"].includes(text) || /^name [^\r\n]{1,160}$/.test(text)) {
          phoneCheckpoints = text === "checkpoints";
          if (phoneCheckpoints) setCheckpoints(undefined);
          await run("/" + text);
          if (issue()) { phoneCheckpoints = false; throw issue(); }
          return;
        }
        const match = /^(rewind|fork) (\d+)( code)?$/.exec(text);
        if (!match || !checkpoints()?.some(item => item.n === Number(match[2]))) throw "Refresh checkpoints first.";
        setCheckpoints(undefined);
        return run("/" + text);
      }
      if (!connected()) throw "Connect a model on your computer.";
      if (mode() === "full") throw "Switch off Full access on your computer first.";
      if (cmd.type === "aside" && session() && text) {
        setAside({ quote: "", question: text, answer: "", asked: false, live: false });
        return askAside();
      }
      if (cmd.type === "team" && mode() !== "plan" && /^(fix|implement|test|docs) \S/.test(text))
        return send("/team " + text);
      if (cmd.type === "carry" && planned() && mode() === "plan") {
        pickMode(beforePlan);
        return send("Carry out the plan above.");
      }
      if (cmd.type !== "send" || !text || text.startsWith("/")) throw "Use the tools menu for commands.";
      await send(text);
      if (issue()) throw issue();
    },
  });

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
          {providerFields()}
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
      <main classList={{ workspace: true, reviewing: panel(), folded: folded(), "settings-open": page() === "settings" }}>
        <aside class="side" inert={folded()}>
          <div class="side-brand"><Logo small /></div>
          <button classList={{ row: true, nav: true, current: home() && !page() }} disabled={busy()} onClick={() => { setPage(undefined); clearTurn(); }}><Icon name="home" />Home</button>
          <label class="side-search"><Icon name="search" /><input type="search" aria-label="Search sessions" placeholder="Search sessions" value={query()} onInput={e => setQuery(e.currentTarget.value)} spellcheck={false} /></label>
          <button class="row nav" disabled={busy() || !project()} onClick={() => { setPage(undefined); clearTurn(); composer?.focus(); }}><Icon name="plus" />New session</button>
          <button classList={{ row: true, nav: true, current: page() === "skills" }} onClick={() => setPage(page() === "skills" ? undefined : "skills")}><Icon name="book" />Skills</button>
          <div class="pane-heading session-header"><span>PROJECTS</span><button aria-label="Open project" disabled={busy()} onClick={() => void browse()}><Icon name="plus" /></button></div>
          <div class="side-scroll">
            <For each={projects()} fallback={<p class="hint">Open a folder to start.</p>}>{path => <>
              <button classList={{ row: true, project: true, open: path === project() }} title={path} disabled={busy()} onClick={() => pickProject(path)}
                onContextMenu={e => menuAt(e, [
                  { label: "Open", icon: "folder", disabled: busy() || path === project(), run: () => pickProject(path) },
                  { label: "New session here", icon: "plus", disabled: busy(), run: () => { if (path !== project()) pickProject(path); setPage(undefined); clearTurn(); composer?.focus(); } },
                  { label: "Copy path", icon: "copy", run: () => void navigator.clipboard?.writeText(path) },
                ])}><Icon name="folder" /><span>{name(path)}</span></button>
              <Show when={path === project()}>
                <div class="session-list">
                  <For each={shownSessions()} fallback={<p class="hint">{query().trim() ? "No sessions match." : "No saved sessions here yet."}</p>}>{item =>
                    <button classList={{ row: true, current: item.id === session(), sub: item.depth > 0 }} style={{ "--depth": Math.min(item.depth, 4) }} title={item.title || item.id} disabled={busy()} onClick={() => { setPage(undefined); void loadSession(item.id); }}
                      onContextMenu={e => menuAt(e, [
                        { label: "Open", icon: "chevron", disabled: busy() || item.id === session(), run: () => { setPage(undefined); void loadSession(item.id); } },
                        { label: "Rename", icon: "pencil", disabled: busy(), run: () => { setPage(undefined); void Promise.resolve(item.id === session() || loadSession(item.id)).then(() => setRenaming(item.title ?? "")); } },
                        { label: "Export chat", icon: "export", disabled: busy(), run: () => void Promise.resolve(item.id === session() || loadSession(item.id)).then(() => setPage("export")) },
                        { label: "Open a sub-session", icon: "branch", disabled: busy(), run: () => { setPage(undefined); void Promise.resolve(item.id === session() || loadSession(item.id)).then(() => run("/sub")); } },
                        { label: "Copy session ID", icon: "copy", run: () => void navigator.clipboard?.writeText(item.id) },
                      ])}>{item.title || item.id}</button>
                  }</For>
                </div>
              </Show>
            </>}</For>
          </div>
        </aside>
        <div class="pages" ref={pages} hidden={!page() && !captcha()}>
          <Show when={captcha()}>{challenge => <CaptchaLive challenge={challenge()} />}</Show>
          <Show when={!captcha()}>
            <Switch>
              <Match when={page() === "settings"}><Settings at={settingsAt()} pick={setSettingsAt} close={closePage} sections={[
                { id: "general", group: "app", label: "General", icon: "sliders", hint: "How Eviq works with you by default.", keywords: "permission mode ask plan guarded go auto full thinking depth effort", body: () => <>
                  <Group title="Working">
                    <Setting name="Permission mode" hint={modes.find(item => item.value === mode())?.hint}>
                      <Select<Mode> label="Permission mode" value={mode()} options={modes.map(item => ({ value: item.value, label: item.label }))} onChange={pickMode} />
                    </Setting>
                    <Setting name="Thinking depth" hint="How hard the model reasons before it answers. Deeper is slower and uses more tokens.">
                      <Select<Effort | ""> label="Thinking depth" value={effort()} options={[{ value: "", label: "Default" }, ...efforts.map(item => ({ value: item.value, label: item.label }))]} onChange={pickEffort} />
                    </Setting>
                  </Group>
                  <Group title="Keys and commands">
                    <Setting name="Work like" hint="Keys and slash commands follow the agent you already know.">
                      <Select<string> label="Work like" value={choice() || "None of these"} options={agents.filter(agent => agent !== "Surprise me").map(agent => ({ value: agent, label: agent === "None of these" ? "Eviq defaults" : agent }))} onChange={picked => { setChoice(picked); savePreference("eviq.agent", picked); }} />
                    </Setting>
                  </Group>
                </> },
                { id: "appearance", group: "app", label: "Appearance", icon: "spark", hint: "Theme, size and the small details.", keywords: "theme dark light colour color zoom text size density width corners input motion animation mascot", body: () => <Appearance close={closePage} /> },
                { id: "notifications", group: "app", label: "Notifications", icon: "bell", hint: "Know when Eviq finishes or needs you.", keywords: "sound chime taskbar flash alert", body: () => <>
                  <Group title="Sounds">
                    <Setting name="Task finished" hint="A rising chime when Eviq is done."><Toggle label="Sound when a task finishes" on={sounds().done} set={on => hear("done", on)} /></Setting>
                    <Setting name="Approval needed" hint="Two notes when Eviq waits for your yes or no."><Toggle label="Sound when approval is needed" on={sounds().approval} set={on => hear("approval", on)} /></Setting>
                    <Setting name="Errors" hint="A falling chime when a task stops on an error."><Toggle label="Sound on errors" on={sounds().error} set={on => hear("error", on)} /></Setting>
                  </Group>
                  <Group title="Window">
                    <Setting name="Flash the taskbar" hint="While you are in another app, Eviq's taskbar button flashes when it finishes or needs you."><Toggle label="Flash the taskbar" on={flash()} set={on => { setFlash(on); savePreference("eviq.flash", on); }} /></Setting>
                  </Group>
                </> },
                { id: "shortcuts", group: "app", label: "Shortcuts", icon: "list", hint: "Keys that work across the app.", keywords: "keyboard keys hotkeys", body: () => <>
                  <Group title="Everywhere">
                    <Setting name="Show or hide the sidebar"><Keys keys="Ctrl B" /></Setting>
                    <Setting name="Zoom in"><Keys keys="Ctrl +" /></Setting>
                    <Setting name="Zoom out"><Keys keys="Ctrl −" /></Setting>
                    <Setting name="Actual size"><Keys keys="Ctrl 0" /></Setting>
                    <Setting name="Leave a page or Settings"><Keys keys="Esc" /></Setting>
                  </Group>
                  <Group title="In the input box">
                    <Setting name="Switch to Plan and back"><Keys keys="Shift Tab" /></Setting>
                    <Setting name="Queue a message while Eviq works"><Keys keys="Ctrl Enter" /></Setting>
                  </Group>
                </> },
                { id: "providers", group: "models", label: "Providers", icon: "plug", hint: "Where your models come from. Keys stay in the system keychain.", keywords: "model api key ollama anthropic openai openrouter deepseek gemini groq custom endpoint address connect", body: () => { loadDirectory(); return <>
                  <Group title="Connected">
                    <For each={profiles()} fallback={<Setting name="No connected providers" hint="Connect one below. Local (Ollama) needs no key." />}>{item => {
                      const current = () => connected() && same(item, active());
                      return <Setting name={item.model} hint={where(item)}>
                        <Show when={!current()} fallback={<span class="badge">In use</span>}>
                          <button type="button" disabled={testing() || busy()} onClick={() => void useProfile(item)}>Use</button>
                          <button type="button" class="quiet" title="Remove from this list. A saved key stays in the keychain until you forget it." disabled={testing()} onClick={() => dropProfile(item)}>Remove</button>
                        </Show>
                      </Setting>;
                    }}</For>
                  </Group>
                  <Show when={providerIssue() && !connecting()}><p class="warning" role="alert">{providerIssue()}</p></Show>
                  <Group title="Popular">
                    <For each={presets.slice(0, 6)}>{preset =>
                      <Setting name={preset.name} hint={preset.hint}><button type="button" disabled={testing() || busy()} onClick={() => openConnect(preset)}><Icon name="plus" />Connect</button></Setting>
                    }</For>
                  </Group>
                  <Group title={directory().length ? `All providers (${directory().length})` : "All providers"} action={<input type="search" class="group-search" aria-label="Search providers" placeholder="Search providers" spellcheck={false} value={providerQuery()} onInput={e => setProviderQuery(e.currentTarget.value)} />}>
                    <For each={allProviders() || providerQuery().trim() ? listed() : listed().slice(0, 10)} fallback={<Setting name={directory().length ? "Nothing matches" : "Loading…"} hint={directory().length ? "Any other service works through Other OpenAI-compatible below." : undefined} />}>{item => {
                      const preset = presetOf(item);
                      return <Setting name={item.name} hint={preset.hint}><button type="button" disabled={testing() || busy()} onClick={() => openConnect(preset)}><Icon name="plus" />Connect</button></Setting>;
                    }}</For>
                    <Show when={!allProviders() && !providerQuery().trim() && listed().length > 10}>
                      <Setting name={`${listed().length - 10} more providers`}><button type="button" onClick={() => setAllProviders(true)}>Show all</button></Setting>
                    </Show>
                  </Group>
                  <Group title="Your own server">
                    <For each={presets.filter(item => item.provider === "custom" && (!item.base || item.base.startsWith("http://")))}>{preset =>
                      <Setting name={preset.name} hint={preset.hint}><button type="button" disabled={testing() || busy()} onClick={() => openConnect(preset)}><Icon name="plus" />Connect</button></Setting>
                    }</For>
                  </Group>
                  {connectDialog()}
                </>; } },
                { id: "models", group: "models", label: "Models", icon: "spark", hint: "Choose which models appear in the model menu.", keywords: "model menu visible enable context window price cost reasoning", body: () => { loadDirectory(); return <>
                  <label class="settings-search pane-search"><Icon name="search" /><input type="search" aria-label="Search models" placeholder="Search models" spellcheck={false} value={modelQuery()} onInput={e => setModelQuery(e.currentTarget.value)} /></label>
                  <For each={sources()} fallback={<Group><Setting name="No connected providers" hint="Connect a provider in Providers; its models are listed here." /></Group>}>{source => {
                    const [more, setMore] = createSignal(false);
                    const all = () => {
                      const words = modelQuery().trim().toLowerCase();
                      const list = listingFor(source.provider, source.base)?.models ?? [{ id: source.model, name: source.model, context: 0, reasoning: false }];
                      return list.filter(item => !words || `${item.name} ${item.id}`.toLowerCase().includes(words));
                    };
                    return <Show when={all().length}><Group title={where(source)} action={<span class="dim">{all().length} {all().length === 1 ? "model" : "models"}</span>}>
                      <For each={more() || modelQuery().trim() ? all().slice(0, 300) : all().slice(0, 8)}>{item => {
                        const entry: Profile = { provider: source.provider, base: source.base, model: item.id };
                        const saved = () => profiles().some(one => same(one, entry));
                        return <Setting name={item.name} hint={[item.id !== item.name ? item.id : "", describe(item)].filter(Boolean).join(" · ")}>
                          <Toggle label={`Show ${item.name} in the model menu`} on={saved() || menuModels().some(one => same(one, entry))} disabled={saved()} set={on => pin(entry, on)} />
                        </Setting>;
                      }}</For>
                      <Show when={!more() && !modelQuery().trim() && all().length > 8}><Setting name={`${all().length - 8} more models`}><button type="button" onClick={() => setMore(true)}>Show all</button></Setting></Show>
                    </Group></Show>;
                  }}</For>
                </>; } },
                { id: "mcp", group: "tools", label: "MCP servers", icon: "branch", hint: "Tools from other programs that Eviq can use.", keywords: "mcp tools servers import", body: () => <McpPanel project={project()} profile={ecosystem()} close={closePage} /> },
                { id: "remote", group: "tools", label: "Remote", icon: "screen", hint: "Control this project from your iPhone.", keywords: "iphone ios qr pair mobile tailscale", body: () => <remote.Panel /> },
                { id: "network", group: "tools", label: "Network", icon: "globe", hint: "What the commands Eviq runs may connect to.", keywords: "proxy offline domain egress internet", body: () => <NetworkPanel close={closePage} /> },
                { id: "ensemble", group: "experimental", label: "Ensemble", icon: "team", hint: "Experimental. Eviq hands jobs to the other coding agents on this computer and reviews their work.", keywords: "claude code codex grok build pi opencode external agents cli orchestrate experimental", body: () => { if (!found() && !scanning()) void scanAgents(); return <>
                  <Group>
                    <Setting name="Use Ensemble" hint="Eviq splits a large task, gives each part to the agent best suited to it, reviews every agent's changes, and merges only what passes review."><Toggle label="Use Ensemble" on={ensembleOn()} set={on => { setEnsembleOn(on); savePreference("eviq.ensemble", on); }} /></Setting>
                  </Group>
                  <Group title="Agents on this computer" action={<button type="button" disabled={scanning()} onClick={() => void scanAgents()}>{scanning() ? "Checking…" : "Rescan"}</button>}>
                    <For each={found()} fallback={<Setting name={scanning() ? "Looking for agents…" : "No scan yet"} />}>{item => {
                      const pick = () => picks()[item.id] ?? { on: false, model: "" };
                      return <Setting name={item.name} hint={agentState(item)}>
                        <Show when={item.status === "ready" && item.models.length}>
                          <Select<string> label={`${item.name} model`} value={pick().model} disabled={!ensembleOn()} options={[{ value: "", label: "Its default" }, ...item.models.map(one => ({ value: one, label: one }))]} onChange={model => pickAgent(item.id, { model })} />
                        </Show>
                        <Toggle label={`Let Eviq use ${item.name}`} on={item.status === "ready" && pick().on} disabled={item.status !== "ready" || !ensembleOn()} set={on => pickAgent(item.id, { on })} />
                      </Setting>;
                    }}</For>
                  </Group>
                  <Show when={scanIssue()}><p class="warning" role="alert">{scanIssue()}</p></Show>
                  <Group title="Privacy">
                    <Setting name="Where your code goes" hint="Each agent runs with its own account, outside Eviq's sandbox, in a private copy of your project. The job Eviq writes and the files it reads go to that agent's provider. Eviq's own key is never passed to it." />
                    <Setting name="Approvals" hint="Agents edit files without asking but keep their own command rules. In Full access mode they run without their own prompts too." />
                  </Group>
                </>; } },
                { id: "data", group: "data", label: "Data and privacy", icon: "lock", hint: "What Eviq keeps, and where.", keywords: "privacy keychain key reset sessions", body: () => <>
                  <Group title="On this computer">
                    <Setting name="Where your work is kept" hint="Sessions and checkpoints are files in Eviq's folder under your user data. Eviq has no account and no server of its own."><span class="dim">This computer</span></Setting>
                    <Setting name="Saved API key" hint="The key for the provider in use is kept in the system keychain, never in a file."><button type="button" disabled={testing() || provider() === "local"} onClick={() => void forgetKey()}>Forget key</button></Setting>
                  </Group>
                  <Group title="Start over">
                    <Setting name="Reset preferences" hint="Clears this app's preferences and shows the first-run setup again. Sessions and projects are kept."><button type="button" class="danger" disabled={busy()} onClick={() => { Object.keys(localStorage).filter(name => name.startsWith("eviq.")).forEach(name => localStorage.removeItem(name)); location.reload(); }}>Reset</button></Setting>
                  </Group>
                </> },
                { id: "about", group: "data", label: "About", icon: "book", hint: "Version and build.", keywords: "version", body: () => <Group>
                  <Setting name="Eviq Desktop" hint="Desktop app for macOS, Windows and Linux."><span class="dim">{version() ? `Version ${version()}` : ""}</span></Setting>
                </Group> },
              ]} /></Match>
              <Match when={page() === "network"}><NetworkPanel close={closePage} /></Match>
              <Match when={page() === "skills"}><SkillLibrary project={project()} close={closePage} /></Match>
              <Match when={page() === "mcp"}><McpPanel project={project()} profile={ecosystem()} close={closePage} /></Match>
              <Match when={page() === "timeline"}><Timeline actions={activity()} project={project()} session={session()} busy={busy()} close={closePage} /></Match>
              <Match when={page() === "live" && liveScope()} keyed>{scope => <LivePanel project={scope.project} session={scope.id} busy={busy()} close={closePage} />}</Match>
              <Match when={page() === "export"}><Transfer mode="export" project={project()} session={session()} close={closePage} restored={() => {}} /></Match>
              <Match when={page() === "import"}><Transfer mode="import" project={project()} session={session()} close={closePage}
                restored={(target, id) => { setPage(undefined); pickProject(target); void loadSession(id); }} /></Match>
              <Match when={page() === "team"}><TeamStart draft={draft()} close={closePage} start={(role, task) => { setPage(undefined); setDraft(`/team ${role} ${task}`); void send(); }} /></Match>
              <Match when={page() === "checkpoints"}>
                <Page id="checkpoints-title" eyebrow="THIS SESSION" title="Checkpoints" back={closePage}>
                  <Show when={checkpoints()?.length} fallback={<p class="dim">No checkpoints yet. Eviq saves one before every prompt and every change.</p>}>
                    <ul class="checkpoints">
                      <For each={checkpoints()}>{item => <li>
                        <span class="checkpoint-n">#{item.n}</span>
                        <span class="checkpoint-label" title={item.label}>{item.label}<small>{item.prompt ? "Prompt" : "Step"}, {new Date(item.time * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}</small></span>
                        <button class="quiet" title="Restore files and conversation to this point" onClick={() => { setPage(undefined); void run(`/rewind ${item.n}`); }}>Rewind</button>
                        <button class="quiet" title="Restore only the files; keep the conversation" onClick={() => { setPage(undefined); void run(`/rewind ${item.n} code`); }}>Files only</button>
                        <button class="quiet" title="Continue from here in a new session" onClick={() => { setPage(undefined); void run(`/fork ${item.n}`); }}>Fork</button>
                      </li>}</For>
                    </ul>
                  </Show>
                </Page>
              </Match>
            </Switch>
          </Show>
        </div>
        <section classList={{ chat: true, home: home() }} hidden={!!page() || !!captcha()}>
          <div class="chat-head">
            <Show when={tabs().length > 0 && panelShut() && !page()}><button class="icon-button panel-show" aria-label="Show side panel" title="Show side panel" onClick={() => setPanelShut(false)}><Icon name="sidebar" /></button></Show>
            <button class="icon-button" aria-label={folded() ? "Show sidebar" : "Hide sidebar"} title={`${folded() ? "Show" : "Hide"} sidebar (Ctrl+B)`} aria-pressed={!folded()} onClick={fold}><Icon name="sidebar" /></button>
            <Show when={renaming() !== undefined} fallback={<h2 class="chat-title"><Show when={!home() && sessionTitle()}><button type="button" title="Rename" disabled={busy()} onClick={() => setRenaming(sessionTitle() ?? "")}><b>{sessionTitle()}</b><Show when={project()}><small>{project()!.split(/[\\/]/).filter(Boolean).at(-1)}</small></Show></button></Show></h2>}>
              <form class="rename" onSubmit={e => { e.preventDefault(); rename(true); }}>
                <input ref={el => queueMicrotask(() => { el.focus(); el.select(); })} aria-label="Session name" maxLength={80} value={renaming()} onInput={e => setRenaming(e.currentTarget.value)}
                  onKeyDown={e => { if (e.key === "Escape") rename(false); }} onBlur={() => rename(true)} />
              </form>
            </Show>
            <nav class="workspace-nav" aria-label="Workspace tools">
              <Show when={remote.active()}><button class="quiet head-action" onClick={() => openSettings("remote")}>Remote on</button></Show>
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
              <Show when={services().some(item => item.ports.length > 0)}>
                <button type="button" class="quiet head-action port-chip" title="Still running. Click to see it or stop it." onClick={() => { setRunningShut(false); openTab("running"); }}>Port {services().flatMap(item => item.ports).join(", ")}</button>
              </Show>
              <Show when={!home()}>
                <Peek label="Tasks" icon="list" badge={tasks().length ? `${tasks().filter(task => task.status === "done").length}/${tasks().length}` : undefined}>
                  <TaskList tasks={tasks()} people={teamMembers().map(one => ({ name: person(one.member), role: one.member, doing: one.detail, working: one.state === "working" }))} />
                </Peek>
              </Show>
              <Menu label="Workspace" icon="more" align="right" items={[
                { label: "Settings", hint: "Model, behaviour, appearance, tools", icon: "sliders", run: () => openSettings("general") },
                { label: "Timeline", hint: "Every step of this session", icon: "clock", run: () => setPage("timeline") },
                { label: "Screen", hint: "Watch Eviq's display, or take control", icon: "screen", disabled: !session() || !!captcha(), run: () => { setPage(undefined); setScreenOpen(true); openTab("screen"); } },
                { label: "Work in my apps", hint: "Let Eviq use one open app", icon: "screen", disabled: busy() || !session(), run: () => setPage("apps") },
              ]} />
              <Show when={home()} fallback={<button class="quiet head-action" aria-label="Export chat" title="Save this chat as an encrypted .eviq file" disabled={busy() || !session()} onClick={() => setPage("export")}><Icon name="export" /><span>Export chat</span></button>}>
                <button class="quiet head-action" aria-label="Import chat" title="Open a chat from a .eviq file" disabled={busy()} onClick={() => setPage("import")}><Icon name="import" /><span>Import chat</span></button>
              </Show>
              <Show when={hostScope()} keyed>{scope => <HostAccess project={scope.project} session={scope.id} busy={busy()} open={page() === "apps"} show={open => open ? setPage("apps") : closePage()} mount={pages} />}</Show>
            </nav>
          </div>
          <div class="watermark" aria-hidden="true">eviq</div>
          <div class="timeline" ref={timeline} onScroll={() => { if (timeline) pinned = timeline.scrollHeight - timeline.scrollTop - timeline.clientHeight < 80; }}>
            <div class="thread">
              <Show when={member()}>{open => <MemberSession member={open()} log={teamLog()} back={leaveMember} />}</Show>
              <Show when={!member()}>
              <Index each={blocks()}>{(block, index) => {
                // A slot can change kind when another session is opened, so the kind is tracked and the text and items never assumed.
                const role = createMemo(() => block().role);
                const text = () => { const now = block(); return "text" in now ? now.text : ""; };
                const items = () => { const now = block(); return "items" in now ? now.items : []; };
                const talk = () => { const now = block(); return "id" in now ? teamMembers().find(item => item.id === now.id) : undefined; };
                const hidden = () => { const now = block(); return now.fold !== undefined && !openTurns().has(now.fold); };
                const turn = () => { const now = block(); return now.role === "turn" ? now : undefined; };
                const flip = (key: number) => setOpenTurns(old => { const next = new Set(old); if (!next.delete(key)) next.add(key); return next; });
                return <Show when={!hidden()}><Show when={role()} keyed>{now => now === "turn"
                  ? <Show when={turn()}>{t => <button type="button" class="turn-head" aria-expanded={openTurns().has(t().key)} onClick={() => flip(t().key)}>{t().ms ? `Worked for ${span(t().ms!)}` : "Show work"}<Icon name="chevron" /></button>}</Show>
                  : now === "work"
                  ? <WorkGroup items={items()} live={busy() && !reply() && index === blocks().length - 1} />
                  : now === "member" ? <Show when={talk()}>{one => <Conversation member={one()} log={teamLog()} open={() => { mainScroll = timeline?.scrollTop ?? 0; setOpenMember(one().id); pinned = true; follow(); }} />}</Show>
                  : <article class={`message ${now}`} onContextMenu={e => { if (!window.getSelection()?.toString().trim() && !(e.target as HTMLElement).closest("pre")) menuAt(e, [
                      { label: now === "user" ? "Copy message" : "Copy reply", icon: "copy", run: () => void navigator.clipboard?.writeText(text()) },
                      ...(now === "user" ? [{ label: "Edit and resend", icon: "pencil" as const, disabled: busy(), run: () => { setDraft(text()); fit(); composer?.focus(); } }] : []),
                    ]); }}><span class="sr-only">{now === "user" ? "You" : "Eviq"}</span><Markdown text={text()} /><Show when={now === "assistant" && closes(index)}><Copy text={text} /></Show></article>}</Show></Show>;
              }}</Index>
              <Show when={reply()}><article class="message assistant"><span class="sr-only">Eviq</span><Markdown text={reply()} /></article></Show>
              </Show>
              <Show when={planned() && !busy()}>
                <div class="plan-ready"><span>This is a plan. Nothing has been changed.</span><button type="button" class="quiet" onClick={() => { setPlanned(false); composer?.focus(); }}>Revise</button><button type="button" class="primary" onClick={runPlan}>Run this plan</button></div>
              </Show>
              <Show when={approval()}>{card => <div class="reveal"><div><ApprovalCard card={card()} decide={decision => void decide(decision)} /></div></div>}</Show>
              <Show when={question()} keyed>{card => <div class="reveal"><div><QuestionCard card={card} answer={answers => void answer(answers)} /></div></div>}</Show>
            </div>
          </div>
          <div class="dock" ref={dock}>
            <Show when={home()}><p class="home-lead">{project() ? "What should we work on?" : "Open a project to begin."}</p></Show>
            <Show when={issue()}><p class="warning chat-warning" role="alert">{issue()}</p></Show>
            <Show when={confirmFull()}>
              <section class="confirm-inline" role="group" aria-labelledby="full-title" onKeyDown={e => { if (e.key === "Escape") setConfirmFull(false); }}>
                <div><h3 id="full-title">Turn on full access?</h3>
                  <p>Eviq will run commands outside the sandbox and stop asking before it edits files, runs commands or uses the network. It can change anything your account can. Use this only in a disposable environment. It lasts until you pick another mode or quit Eviq.</p></div>
                <div class="page-foot">
                  <button ref={el => queueMicrotask(() => el.focus())} onClick={() => setConfirmFull(false)}>Keep asking</button>
                  <button class="danger" onClick={() => { pickMode("full"); setConfirmFull(false); }}>Turn on full access</button>
                </div>
              </section>
            </Show>
            <Mascot state={kitchen()} typing={!!draft()}>
              <Show when={approval()}><p><b>Waiting for you</b>An action needs your approval above.</p></Show>
              <For each={steps().filter(step => step.content === undefined)}>{step => <p><b>Running <Elapsed since={step.at ?? Date.now()} /></b><code>{step.title}</code></p>}</For>
              <Show when={tasks().find(task => task.status === "active")}>{task => <p><b>Current task</b>{task().text}</p>}</Show>
              <For each={services().filter(item => item.keep)}>{item => <p><b>In the background <Elapsed since={item.started} /></b>{item.ports.length ? `Port ${item.ports.join(", ")} is running` : <code>{item.command}</code>}</p>}</For>
              <Show when={queue().length > 0}><p><b>Held for later</b>{queue().length === 1 ? "1 message" : `${queue().length} messages`}</p></Show>
              <Show when={!approval() && !steps().some(step => step.content === undefined)}><p>{busy() ? "Thinking it over." : done() ? "All done. Tell me what's next." : "Nothing is running. Tell me what to build."}</p></Show>
            </Mascot>
            <Show when={lookBefore()}>{change =>
              <div class="look-card" role="status">
                <span><b>Look changed</b> {change().what}</span>
                <button type="button" class="quiet" onClick={() => { restoreLook(change().before); setLookBefore(); }}>Undo</button>
                <button type="button" class="quiet" onClick={() => setLookBefore()}>Keep</button>
              </div>}</Show>
            <Show when={queue().length > 0}>
              <ul class="held" aria-label="Messages held for later">
                <For each={queue()}>{(text, index) => <li>
                  <span title={text}>{text}</span>
                  <Show when={index() > 0}><button type="button" class="icon-button" aria-label="Send this one first" title="Send first" onClick={() => setQueue(old => [text, ...old.filter((_, at) => at !== index())])}><Icon name="send" /></button></Show>
                  <button type="button" class="icon-button" aria-label="Edit this message" title="Edit" onClick={() => { setQueue(old => old.filter((_, at) => at !== index())); setDraft(text); fit(); composer?.focus(); }}><Icon name="pencil" /></button>
                  <button type="button" class="icon-button shut" aria-label="Remove this message" title="Remove" onClick={() => setQueue(old => old.filter((_, at) => at !== index()))}><Icon name="plus" /></button>
                </li>}</For>
              </ul>
            </Show>
            <Show when={member()}>{open => <ReadOnlyBar member={open()} back={leaveMember} />}</Show>
            <form class="composer" hidden={!!member()} onSubmit={e => { e.preventDefault(); void send(); }}>
              <textarea ref={composer} aria-label="Message for Eviq" placeholder={home() ? "Ask anything, or describe what to build" : busy() ? "Tell Eviq something while it works" : "Reply to Eviq"} rows={1} value={draft()} onInput={e => { setDraft(e.currentTarget.value); fit(); }} onKeyDown={e => {
                if (e.key === "Tab" && e.shiftKey && !busy()) { e.preventDefault(); togglePlan(); return; }
                if (busy() && e.key === "Enter" && e.ctrlKey) { e.preventDefault(); sendLater(); return; }
                const action = composerKey(ecosystem(), e);
                if (action === "send") { e.preventDefault(); void send(); }
                if (action === "newline") {
                  e.preventDefault();
                  e.currentTarget.setRangeText("\n", e.currentTarget.selectionStart, e.currentTarget.selectionEnd, "end");
                  setDraft(e.currentTarget.value); fit();
                }
              }} />
              <div class="compose-actions">
                <Menu label="Add" icon="plus" up={!home()} title="Add files, or plan first" items={[
                  { label: "Add files", hint: "Attach files from this project", icon: "folder", disabled: !project(), run: () => void attach() },
                  { label: "Side chat", hint: "A question that stays out of this conversation", icon: "spark", disabled: !session(), run: () => openAside() },
                  { label: "Sub-session", hint: "Continue in a copy listed under this one", icon: "branch", disabled: busy() || !session(), run: () => void run("/sub") },
                  { label: "Plan mode", hint: "Reads and proposes, changes nothing", icon: "pencil", current: mode() === "plan", disabled: busy(), run: togglePlan },
                ]} />
                <Show when={connected()} fallback={<button type="button" class="quiet model-control" title="Connect a model" disabled={busy()} onClick={() => setScreen("provider")}><span class="model-name">Connect model</span><Icon name="chevron" /></button>}>
                  <div class="model-menu"><Menu label="Model" up={!home()} disabled={busy()} items={[
                    { label: active().model, hint: `Thinking: ${depthName()}`, icon: "spark", sub: [
                      { label: "Default", hint: "Whatever the model normally uses", icon: "depth0", current: effort() === "", run: () => pickEffort("") },
                      ...efforts.map((item, at) => ({ label: item.label, hint: item.hint, icon: `depth${at + 1}` as IconName, current: effort() === item.value, run: () => pickEffort(item.value) })),
                    ] },
                    ...[...profiles(), ...menuModels().filter(one => !profiles().some(item => same(item, one)))].filter(item => !same(item, active())).slice(0, 8).map(item => ({ label: item.model, hint: where(item), icon: "plug" as IconName, run: () => void useProfile(item) })),
                    { label: "Add or change model", hint: "Providers, addresses and keys", icon: "sliders", run: () => openSettings("providers") },
                  ]}><span class="model-name">{model()}</span><Show when={effort()}><span class="model-depth">{depthName()}</span></Show><Icon name="chevron" /></Menu></div>
                </Show>
                <button type="button" class="icon-button" aria-label="Start a team of agents" title={mode() === "plan" ? "A team changes files; leave plan mode first" : "Start a team of agents"} disabled={busy() || !project() || mode() === "plan"} onClick={() => connected() ? setPage("team") : setScreen("provider")}><Icon name="team" /></button>
                <Show when={mode() === "plan"}><button type="button" class="quiet plan-toggle on" title="Plan mode is on: Eviq reads and proposes, and changes nothing. Click to turn off (Shift+Tab)" disabled={busy()} onClick={togglePlan}><Icon name="check" />Plan</button></Show>
                <Menu label="Mode" icon={mode() === "full" ? "lock" : "shield"} up={!home()} disabled={busy()} title="Mode: what Eviq may do without asking" items={modes.map(item => ({
                  label: item.label, hint: item.hint, icon: item.value === "full" ? "lock" as const : "shield" as const, current: mode() === item.value, danger: item.value === "full",
                  run: () => item.value === "full" && mode() !== "full" ? setConfirmFull(true) : pickMode(item.value),
                }))}><span classList={{ "mode-name": true, full: mode() === "full" }}>{modes.find(item => item.value === mode())!.label}</span></Menu>
                <span class="compose-hint" role="status">{notice() || (busy() ? "" : `${ecosystem() === "claude-code" ? "Alt + Enter" : ecosystem() === "codex" ? "Ctrl + J" : "Shift + Enter"} for a new line`)}</span>
                <Show when={busy() && draft().trim()}>
                  <button class="quiet later" type="button" title="Hold this until Eviq finishes, then send it (Ctrl + Enter)" onClick={sendLater}>Send later</button>
                  <button class="send" type="submit" aria-label="Send now" title="Send now: Eviq reads it at its next step (Enter)"><Icon name="send" /></button>
                </Show>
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
        <Show when={panel()}>
          <aside class="review" aria-label="Side panel">
            <div class="tabs" role="tablist">
              <For each={tabs()}>{item =>
                <span classList={{ tab: true, on: shownTab() === item.id }}>
                  <button type="button" role="tab" aria-selected={shownTab() === item.id} onClick={() => setTab(item.id)}><Icon name={item.icon} />{item.label}<Show when={item.id === "changes"}><span class="count">{diffs().length}</span></Show><Show when={item.id === "running"}><span class="count">{services().length}</span></Show></button>
                  <button type="button" class="tab-shut" aria-label={`Close ${item.label}`} title="Close" onClick={() => shutTab(item.id)}><Icon name="plus" /></button>
                </span>}</For>
              <button type="button" class="icon-button tabs-hide" aria-label="Hide side panel" title="Hide panel" onClick={() => setPanelShut(true)}><Icon name="sidebar" /></button>
            </div>
            <Switch>
              <Match when={shownTab() === "side" && aside()}>{now =>
                <section class="aside" role="tabpanel" aria-label="Side chat">
                  <p class="hint">Answered from this conversation, and kept out of it.</p>
                  <Show when={now().quote}><blockquote>{now().quote}</blockquote></Show>
                  <Show when={now().asked} fallback={
                    <form onSubmit={e => { e.preventDefault(); void askAside(); }}>
                      <input ref={asideBox} aria-label="Side question" placeholder={now().quote ? "Ask about this" : "Ask a quick question"} value={now().question} disabled={busy()}
                        onInput={e => setAside(old => old && { ...old, question: e.currentTarget.value })} onKeyDown={e => { if (e.key === "Escape") { e.stopPropagation(); setAside(undefined); } }} />
                      <button type="submit" class="primary" disabled={busy() || !now().question.trim()}>Ask</button>
                    </form>}>
                    <p class="aside-q">{now().question}</p>
                    <Show when={now().answer} fallback={<p class="shimmer">Thinking</p>}><Markdown text={now().answer} /></Show>
                    <Show when={!now().live && !busy()}><div class="aside-foot">
                      <Copy text={() => now().answer} />
                      <button type="button" class="quiet" onClick={() => { setAside(old => old && { ...old, asked: false, question: "" }); queueMicrotask(() => asideBox?.focus()); }}>Ask another</button>
                      <button type="button" class="quiet" onClick={() => { quote(now().answer); setAside(undefined); }}>Bring into chat</button>
                    </div></Show>
                  </Show>
                                </section>}</Match>
              <Match when={shownTab() === "changes"}>
                <div class="tab-body" role="tabpanel" aria-label="Changes">
                  <For each={diffs()}>{(diff, index) => <button classList={{ row: true, current: index() === selectedDiff() }} onClick={() => setSelectedDiff(index())}>{diff.path}</button>}</For>
                  <Show when={activeDiff()}>{diff => <pre class="diff"><For each={diffLines(diff().before, diff().after)}>{line => <span class={line[0] === "+" ? "added" : line[0] === "-" ? "removed" : ""}>{line}{"\n"}</span>}</For></pre>}</Show>
                </div>
              </Match>
              <Match when={shownTab() === "running"}>
                <div class="tab-body running" role="tabpanel" aria-label="Running">
                  <For each={services()}>{item =>
                    <article class="service">
                      <header><b>{item.ports.length ? `Port ${item.ports.join(", ")}` : "No port yet"}</b><Elapsed since={item.started} /></header>
                      <code title={item.command}>{item.command}</code>
                      <small>{!item.keep ? "Ends when Eviq finishes this task." : item.ports.length && !item.reachable ? "Kept running inside the sandbox. Your browser cannot reach it from outside." : "Kept running in the background until you stop it."}</small>
                      <div class="service-actions">
                        <For each={item.reachable ? item.ports : []}>{port => <button type="button" class="quiet" onClick={() => void invoke("open_service", { port }).catch(error => setNotice(String(error)))}><Icon name="globe" />Open {port}</button>}</For>
                        <button type="button" class="quiet danger" onClick={() => void invoke("stop_service", { holder: item.holder, id: item.id }).catch(error => setNotice(String(error)))}><Icon name="stop" />Stop</button>
                      </div>
                    </article>}</For>
                </div>
              </Match>
              <Match when={shownTab() === "screen" && session() && project() ? { id: session()!, project: project() } : undefined} keyed>{scope =>
                <div class="tab-body" role="tabpanel" aria-label="Screen"><LivePanel tab project={scope.project} session={scope.id} busy={busy()} close={() => shutTab("screen")} /></div>}</Match>
            </Switch>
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

applyTheme();
render(() => <><TitleBar /><ErrorBoundary fallback={(cause, reset) => <ReportError retry={reset} cause={cause} />}><App /></ErrorBoundary><ContextMenu /></>, document.getElementById("root")!);
