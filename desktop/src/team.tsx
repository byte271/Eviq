import { createEffect, createMemo, createSignal, For, Index, onCleanup, Show } from "solid-js";
import { WorkGroup, type Work } from "./work";
import type { Step } from "./step";
import { Icon } from "./icons";
import { menuAt } from "./context";
import Page from "./page";
import Markdown from "./markdown";

/** `started` and `ended` are the desktop's own clock, set when the member's events arrive. */
export type Member = { id: number; member: string; state: "working" | "done" | "failed"; detail: string; started?: number; ended?: number };
export type Plan = { role: string; members: string[]; rounds: number };

const teams = [
  { name: "fix", label: "Fix", hint: "Explore, implement, test, then review. Review can send the work back twice.", members: ["explore", "implement", "test", "review"] },
  { name: "docs", label: "Docs", hint: "Write documentation, then check every claim against the code.", members: ["docs", "review"] },
  { name: "implement", label: "Implement", hint: "One agent makes the change in a private copy.", members: ["implement"] },
  { name: "test", label: "Test", hint: "One agent reproduces the bug and writes or runs tests.", members: ["test"] },
];

/** Asks which team to start and on what. Starting costs several times a normal prompt, so it is always confirmed here. */
export function TeamStart(props: { draft: string; close: () => void; start: (role: string, task: string) => void }) {
  const [role, setRole] = createSignal("fix");
  const [task, setTask] = createSignal(props.draft);
  const chosen = () => teams.find(team => team.name === role())!;
  return <Page id="team-title" eyebrow="SEVERAL AGENTS" title="Start a team" back={props.close}>
    <form class="team-start" onSubmit={e => { e.preventDefault(); if (task().trim()) props.start(role(), task().trim()); }}>
      <p class="dim">Several agents work in a private copy of the project. Only finished, reviewed changes are merged back, and one undo removes them.</p>
      <div class="team-roles" role="radiogroup" aria-label="Team">
        <For each={teams}>{team => <button type="button" role="radio" aria-checked={role() === team.name} classList={{ on: role() === team.name }} onClick={() => setRole(team.name)}>{team.label}</button>}</For>
      </div>
      <p class="team-hint">{chosen().hint}</p>
      <ol class="team-line" aria-label="Members, in order">
        <For each={chosen().members}>{name => <li><Face role={name} /><Who role={name} /></li>}</For>
      </ol>
      <textarea ref={el => queueMicrotask(() => el.focus())} aria-label="Task for the team" placeholder="What should the team do?" rows={3} value={task()} onInput={e => setTask(e.currentTarget.value)} />
      <p class="dim">Expect several times the tokens of a normal prompt. Team members cannot use the network, install software or control the computer.</p>
      <div class="page-foot"><button class="primary" type="submit" disabled={!task().trim()}>Start team</button></div>
    </form>
  </Page>;
}

const people: Record<string, string> = { explore: "Alex", implement: "Sam", test: "Riley", review: "Jordan", docs: "Morgan", plan: "Casey", design: "Taylor" };
const spare = ["Quinn", "Avery", "Rowan", "Skyler", "Emery", "Reese"];
/** Every role keeps one name, so "Alex" is always the one who explores. */
export const person = (role: string) => people[role] ?? spare[[...role].reduce((sum, c) => sum + c.charCodeAt(0), 0) % spare.length];
const title = (role: string) => role.charAt(0).toUpperCase() + role.slice(1);
export const fullName = (role: string) => `${person(role)}, ${title(role)}`;

/** A member as shown everywhere: the name, with the role in small type under it. */
function Who(props: { role: string }) {
  return <span class="team-who"><b>{person(props.role)}</b><small>{title(props.role)}</small></span>;
}

function Face(props: { role: string }) {
  return <span class="team-face" data-role={props.role} aria-hidden="true">{person(props.role).charAt(0)}</span>;
}

/** Shows each team member and what it is doing right now. A member opens its own session. */
export function TeamPanel(props: { plan: Plan; members: Member[]; busy: boolean; open: (id: number) => void }) {
  const latest = (name: string) => props.members.filter(item => item.member === name).at(-1);
  const runs = (name: string) => props.members.filter(item => item.member === name).length;
  return <section class="team-panel" aria-label={`Team ${props.plan.role}`}>
    <header><Icon name="team" /><b>{title(props.plan.role)} team</b><span class="dim">{props.busy ? "working in a private copy" : "finished"}</span></header>
    <ol>
      <For each={props.plan.members}>{name => {
        const state = () => latest(name)?.state ?? (props.busy ? "waiting" : "skipped");
        return <li data-state={state()}>
          <button type="button" disabled={!latest(name)} title={latest(name) ? `Open ${person(name)}'s session` : `${person(name)} has not started`} onClick={() => { const run = latest(name); if (run) props.open(run.id); }}
            onContextMenu={e => { const run = latest(name); menuAt(e, run ? [
              { label: `Open ${person(name)}'s session`, icon: "chevron", run: () => props.open(run.id) },
              { label: "Copy latest step", icon: "copy", disabled: !run.detail, run: () => void navigator.clipboard?.writeText(run.detail ?? "") },
            ] : []); }}>
            <Face role={name} />
            <Who role={name} />
            <span class="team-detail"><Show when={runs(name) > 1}>Round {runs(name)}: </Show>{latest(name)?.detail || (state() === "waiting" ? "Waiting for its turn" : state() === "working" ? "Starting…" : state() === "skipped" ? "Did not run" : "")}</span>
            <span class="team-state"><span class="team-dot" aria-hidden="true" />{state()}</span>
            <Icon name="chevron" />
          </button>
        </li>;
      }}</For>
    </ol>
  </section>;
}

export type Entry = { id: number; kind: "brief" | "text" | "call" | "result" | "notice" | "user" | "report"; text: string; call?: string; tool?: string; ok?: boolean; pending?: boolean; lost?: boolean };

/** Folds a new entry into a member's log: streamed text joins the previous text, a result joins its call. */
export function logged(log: Entry[], entry: Entry): Entry[] {
  const last = log.at(-1);
  if (entry.kind === "text" && last?.kind === "text" && last.id === entry.id) return [...log.slice(0, -1), { ...last, text: last.text + entry.text }];
  if (entry.kind === "report") {
    const at = log.length - 1;
    if (at >= 0 && log[at].id === entry.id && log[at].kind === "text" && log[at].text.trim() === entry.text.trim()) return log.map((item, index) => index === at ? { ...item, kind: "report" as const } : item);
  }
  if (entry.kind === "user") {
    const at = log.findIndex(item => item.id === entry.id && item.pending && item.text === entry.text);
    if (at >= 0) return log.map((item, index) => index === at ? { ...item, pending: false } : item);
  }
  return [...log, entry].slice(-4000);
}

const span = (ms: number) => ms < 60_000 ? `${Math.max(1, Math.round(ms / 1000))}s` : `${Math.floor(ms / 60_000)}m ${Math.round(ms % 60_000 / 1000)}s`;

/** The current time, ticking each second while `live` holds. */
function clock(live: () => boolean) {
  const [now, setNow] = createSignal(Date.now());
  createEffect(() => {
    if (!live()) return;
    const timer = setInterval(() => setNow(Date.now()), 1000);
    onCleanup(() => clearInterval(timer));
  });
  return now;
}

/** What the lead asked a member for, as a short label: the first line of its brief. */
export function topic(log: Entry[], id: number): string {
  const brief = log.find(item => item.id === id && item.kind === "brief")?.text ?? "";
  const line = brief.split("\n").map(text => text.replace(/^(\[[^\]]*\]\s*)+/, "").trim()).find(Boolean) ?? "";
  return line.length > 80 ? `${line.slice(0, 79)}…` : line;
}

/** A review ends with one verdict line; other roles have none. */
function verdict(report?: string): "approve" | "changes" | undefined {
  const last = report?.trim().split("\n").at(-1)?.trim();
  return last === "VERDICT: approve" ? "approve" : last === "VERDICT: changes needed" ? "changes" : undefined;
}

function useMember(member: () => Member, log: () => Entry[]) {
  const live = () => member().state === "working";
  const now = clock(live);
  const mine = () => log().filter(item => item.id === member().id);
  const report = () => mine().find(item => item.kind === "report")?.text;
  const time = () => { const at = member().started; return at ? span((member().ended ?? now()) - at) : ""; };
  /** How the outcome reads in a sentence that starts with the member's name. */
  const outcome = () => {
    if (live()) return "is working";
    if (member().state === "failed") return "stopped";
    const said = verdict(report());
    return said === "approve" ? "approved the change" : said === "changes" ? "asked for changes" : "reported back";
  };
  return { live, mine, report, time, outcome, verdict: () => verdict(report()) };
}

/** The line in the main conversation for one conversation between Eviq and a member. Opening it shows that conversation, read-only. */
export function Conversation(props: { member: Member; log: Entry[]; open: () => void }) {
  const one = useMember(() => props.member, () => props.log);
  const name = () => person(props.member.member);
  const said = () => one.live() ? `Working with ${name()}` : `${name()} ${one.outcome()}`;
  return <div class="handoff">
    <button type="button" class="handoff-line" data-state={props.member.state} data-verdict={one.verdict()} onClick={props.open}
      title={[topic(props.log, props.member.id), `Open Eviq's conversation with ${name()} (${title(props.member.member)}). You can read it, not write in it.`].filter(Boolean).join("\n")}
      onContextMenu={e => menuAt(e, [
        { label: `Open conversation with ${name()}`, icon: "chevron", run: props.open },
        { label: "Copy report", icon: "copy", disabled: !one.report(), run: () => void navigator.clipboard?.writeText(one.report() ?? "") },
      ])}>
      <Face role={props.member.member} />
      <span class="handoff-said" classList={{ shimmer: one.live() }}>{said()}</span>
      <Show when={one.live() && props.member.detail}><span class="handoff-now">{props.member.detail}</span></Show>
      <span class="handoff-time">{one.time()}</span>
      <Icon name="chevron" />
    </button>
  </div>;
}

type Row = { kind: "from"; lead: boolean } | { kind: "entry"; entry: Entry } | { kind: "work"; items: Work[] } | { kind: "verdict"; said: "approve" | "changes" };

/** One conversation between Eviq, as lead, and a member: the task it gave, everything the member said and did, and its report. */
export function MemberSession(props: { member: Member; log: Entry[]; back: () => void }) {
  const one = useMember(() => props.member, () => props.log);
  const name = () => person(props.member.member);
  /** Who speaks is marked once each time it changes; the member's tool calls fold into one row per stretch, as in the main conversation. */
  const rows = createMemo(() => {
    const mine = one.mine(), results = new Map(mine.flatMap(item => item.kind === "result" && item.call ? [[item.call, item] as const] : []));
    const out: Row[] = [];
    let lead: boolean | undefined;
    for (const entry of mine) {
      if (entry.kind === "result") continue;
      const from = entry.kind === "brief" ? true : entry.kind === "notice" || entry.kind === "user" ? undefined : false;
      if (from !== undefined && from !== lead) { out.push({ kind: "from", lead: from }); lead = from; }
      if (entry.kind === "call") {
        const result = entry.call ? results.get(entry.call) : undefined;
        const step: Step = { id: entry.call ?? "", tool: entry.tool ?? entry.text.split(" ")[0], title: entry.text, content: result?.text ?? (one.live() ? undefined : ""), error: result?.ok === false };
        const last = out.at(-1);
        if (last?.kind === "work") last.items.push({ kind: "step", step }); else out.push({ kind: "work", items: [{ kind: "step", step }] });
        continue;
      }
      out.push({ kind: "entry", entry });
      const said = entry.kind === "report" ? verdict(entry.text) : undefined;
      if (said) out.push({ kind: "verdict", said });
    }
    return out;
  });
  const state = () => one.live() ? `working for ${one.time()}` : props.member.state === "done" ? `finished in ${one.time()}` : `stopped after ${one.time()}`;
  return <section class="member-session" aria-label={`Eviq's conversation with ${fullName(props.member.member)}, read-only`}>
    <header>
      <button type="button" class="quiet" onClick={props.back} title="Back to the main conversation (Esc)"><Icon name="chevron" />Main session</button>
      <Face role={props.member.member} />
      <div><b>Eviq and {name()}</b><span class="dim">{title(props.member.member)}<span class="member-state" data-state={props.member.state}>{state()}</span></span></div>
    </header>
    <Show when={rows().length} fallback={<p class="member-notice dim">{name()} has not started yet.</p>}>
      <Index each={rows()}>{(row, index) => {
        const kind = createMemo(() => row().kind);
        const get = <K extends Row["kind"]>(k: K) => { const now = row(); return (now.kind === k ? now : undefined) as Extract<Row, { kind: K }> | undefined; };
        return <Show when={kind()} keyed>{k => {
          if (k === "from") return <p class="member-from">{get("from")?.lead ? <>Message from Eviq</> : <><Face role={props.member.member} />Message from {name()}</>}</p>;
          if (k === "work") return <WorkGroup items={get("work")?.items ?? []} live={one.live() && index === rows().length - 1} />;
          if (k === "verdict") return <p class="member-verdict" data-verdict={get("verdict")?.said}>{name()} {get("verdict")?.said === "approve" ? "approved the change" : "asked for changes"}</p>;
          const entry = () => get("entry")?.entry;
          return <Show when={entry()}>{now => {
            const it = now();
            if (it.kind === "brief") return <article class="message user lead"><Markdown text={it.text} /></article>;
            if (it.kind === "user") return <p class="member-notice dim">Note from you: {it.text}</p>;
            if (it.kind === "notice") return <p class="member-notice dim">{it.text}</p>;
            return <article class="message assistant"><Markdown text={it.kind === "report" ? it.text.replace(/\n?VERDICT: (approve|changes needed)\s*$/, "") : it.text} /></article>;
          }}</Show>;
        }}</Show>;
      }}</Index>
    </Show>
  </section>;
}

/** Stands in for the composer while a member's conversation is open: only Eviq writes to its members. */
export function ReadOnlyBar(props: { member: Member; back: () => void }) {
  return <div class="read-only-bar" role="note">
    <Icon name="lock" />
    <span>Only Eviq can message {person(props.member.member)}. To change direction, tell Eviq.</span>
    <button type="button" class="quiet" onClick={props.back}>Back to main session</button>
  </div>;
}
