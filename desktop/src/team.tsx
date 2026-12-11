import { createSignal, For, Show } from "solid-js";
import { Icon } from "./icons";

export type Member = { id: number; member: string; state: "working" | "done" | "failed"; detail: string };
export type Plan = { role: string; members: string[]; rounds: number };

const teams = [
  { name: "fix", label: "Fix", hint: "Explore, implement, test, then review. Review can send the work back twice.", members: ["explore", "implement", "test", "review"] },
  { name: "docs", label: "Docs", hint: "Write documentation, then check every claim against the code.", members: ["docs", "review"] },
  { name: "implement", label: "Implement", hint: "One agent makes the change in a private copy.", members: ["implement"] },
  { name: "test", label: "Test", hint: "One agent reproduces the bug and writes or runs tests.", members: ["test"] },
];

/** Asks which team to start and on what. Starting costs several times a normal prompt, so it is always confirmed here. */
export function TeamDialog(props: { draft: string; close: () => void; start: (role: string, task: string) => void }) {
  const [role, setRole] = createSignal("fix");
  const [task, setTask] = createSignal(props.draft);
  const chosen = () => teams.find(team => team.name === role())!;
  return <div class="scrim" onKeyDown={e => { if (e.key === "Escape") props.close(); }}>
    <form class="modal team-dialog" role="dialog" aria-modal="true" aria-labelledby="team-title" onSubmit={e => { e.preventDefault(); if (task().trim()) props.start(role(), task().trim()); }}>
      <h2 id="team-title">Start a team</h2>
      <p class="dim">Several agents work in a private copy of the project. Only finished, reviewed changes are merged back, and one undo removes them.</p>
      <div class="team-roles" role="radiogroup" aria-label="Team">
        <For each={teams}>{team => <button type="button" role="radio" aria-checked={role() === team.name} classList={{ on: role() === team.name }} onClick={() => setRole(team.name)}>{team.label}</button>}</For>
      </div>
      <p class="team-hint">{chosen().hint}</p>
      <ol class="team-line" aria-label="Members, in order">
        <For each={chosen().members}>{name => <li>{name}</li>}</For>
      </ol>
      <textarea ref={el => queueMicrotask(() => el.focus())} aria-label="Task for the team" placeholder="What should the team do?" rows={3} value={task()} onInput={e => setTask(e.currentTarget.value)} />
      <p class="dim">Expect several times the tokens of a normal prompt. Team members cannot use the network, install software or control the computer.</p>
      <div class="modal-actions"><button type="button" onClick={props.close}>Cancel</button><button class="primary" type="submit" disabled={!task().trim()}>Start team</button></div>
    </form>
  </div>;
}

/** Shows each team member and what it is doing right now. */
export function TeamPanel(props: { plan: Plan; members: Member[]; busy: boolean }) {
  const latest = (name: string) => props.members.filter(item => item.member === name).at(-1);
  const runs = (name: string) => props.members.filter(item => item.member === name).length;
  return <section class="team-panel" aria-label={`Team ${props.plan.role}`}>
    <header><Icon name="team" /><b>Team · {props.plan.role}</b><span class="dim">{props.busy ? "working in a private copy" : "finished"}</span></header>
    <ol>
      <For each={props.plan.members}>{name => {
        const state = () => latest(name)?.state ?? (props.busy ? "waiting" : "skipped");
        return <li data-state={state()}>
          <span class="team-dot" aria-hidden="true" />
          <span class="team-name">{name}<Show when={runs(name) > 1}><small> round {runs(name)}</small></Show></span>
          <span class="team-detail" title={latest(name)?.detail}>{latest(name)?.detail || (state() === "waiting" ? "Waiting for its turn" : state() === "working" ? "Starting…" : state() === "skipped" ? "Did not run" : "")}</span>
          <span class="team-state">{state()}</span>
        </li>;
      }}</For>
    </ol>
  </section>;
}
