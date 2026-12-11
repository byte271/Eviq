import { createSignal, For, Show } from "solid-js";
import { Icon } from "./icons";
import { menuAt } from "./context";
import Page from "./page";
import Markdown from "./markdown";

export type Member = { id: number; member: string; state: "working" | "done" | "failed"; detail: string };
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

/** One member's own session: its brief, everything it said and did, and its report. */
export function MemberSession(props: { member: Member; log: Entry[]; back: () => void }) {
  const mine = () => props.log.filter(item => item.id === props.member.id);
  const result = (call?: string) => mine().find(item => item.kind === "result" && item.call === call);
  return <section class="member-session" aria-label={`${fullName(props.member.member)} session`}>
    <header>
      <button type="button" class="quiet" onClick={props.back}><Icon name="chevron" />Team</button>
      <Face role={props.member.member} />
      <div><b>{person(props.member.member)}</b><span class="dim" data-state={props.member.state}><span class="team-dot" aria-hidden="true" />{title(props.member.member)}, {props.member.state === "working" ? "working in a private copy" : props.member.state === "done" ? "finished" : "failed"}</span></div>
    </header>
    <Show when={mine().length} fallback={<p class="dim">{person(props.member.member)} has not reported anything yet.</p>}>
      <For each={mine()}>{entry => {
        switch (entry.kind) {
          case "brief": return <details class="member-brief"><summary>Task from the lead</summary><Markdown text={entry.text} /></details>;
          case "call": return <details class="member-step" data-ok={result(entry.call)?.ok ?? "running"}>
            <summary><span class="team-dot" aria-hidden="true" /><code>{entry.text}</code></summary>
            <pre>{result(entry.call)?.text || "Still running…"}</pre>
          </details>;
          case "result": return null;
          case "user": return <article class="message user" classList={{ pending: entry.pending, lost: entry.lost }}><span class="sr-only">You</span><p>{entry.text}</p><Show when={entry.pending || entry.lost}><small>{entry.lost ? `Not delivered: ${person(props.member.member)} had already finished` : `${person(props.member.member)} reads this at the next step`}</small></Show></article>;
          case "notice": return <p class="member-notice dim">{entry.text}</p>;
          case "report": return <article class="message assistant member-report"><span class="member-label">Report</span><Markdown text={entry.text} /></article>;
          default: return <article class="message assistant"><span class="sr-only">{person(props.member.member)}</span><Markdown text={entry.text} /></article>;
        }
      }}</For>
    </Show>
  </section>;
}
