import { invoke } from "@tauri-apps/api/core";
import { For, Show, createMemo, createSignal, onMount } from "solid-js";
import "./network.css";
import "./skills.css";

type Skill = { name: string; description: string; source: string; source_title: string; path: string; state: string; risk: string; evidence: string[]; ignored: string[] };
const own = new Set(["eviq", "builtin", "project"]);

/** Every skill on this machine, grouped by the tool that installed it. Skills from other tools are used where they are. */
export default function SkillLibrary(props: { project: string; close: () => void }) {
  let dialog!: HTMLDialogElement;
  const [skills, setSkills] = createSignal<Skill[]>();
  const [filter, setFilter] = createSignal("all");
  const [query, setQuery] = createSignal("");
  const [review, setReview] = createSignal<Skill>();
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal("");
  const [notice, setNotice] = createSignal("");

  async function request(data: object, done = "") {
    if (busy()) return;
    setBusy(true); setError(""); setNotice("");
    try {
      setSkills((await invoke<{ skills: Skill[] }>("skill_data", { project: props.project || null, request: data })).skills);
      setNotice(done);
    } catch (err) { setError(String(err)); }
    finally { setBusy(false); }
  }
  onMount(() => { dialog.showModal(); void request({ action: "list" }); });

  const groups = createMemo(() => {
    const seen = new Map<string, { source: string; title: string; count: number }>();
    for (const skill of skills() ?? []) {
      const group = seen.get(skill.source) ?? { source: skill.source, title: skill.source_title, count: 0 };
      group.count += 1;
      seen.set(skill.source, group);
    }
    return [...seen.values()];
  });
  const shown = createMemo(() => {
    const words = query().trim().toLowerCase();
    return (skills() ?? []).filter(skill =>
      (filter() === "all" || skill.source === filter()) &&
      (!words || skill.name.toLowerCase().includes(words) || skill.description.toLowerCase().includes(words)));
  });
  const adopt = (skill: Skill, force = false) => void request({ action: "adopt", source: skill.source, name: skill.name, force }, `${skill.name} is now in use. It stays where ${skill.source_title} put it.`);

  return <dialog class="workspace-dialog skills-dialog" ref={dialog} onClose={props.close} aria-labelledby="skills-heading">
    <header><div><span class="eyebrow">LIBRARY</span><h2 id="skills-heading">Skills</h2></div><button onClick={() => dialog.close()}>Close</button></header>
    <p class="hint">Skills already installed by your other tools can be used here as they are. Nothing is copied or reinstalled, and a skill that changes later stops loading until you adopt it again.</p>
    <Show when={error()}><p class="issue" role="alert">{error()}</p></Show>
    <Show when={notice()}><p role="status">{notice()} New sessions pick it up.</p></Show>
    <div class="skills-bar">
      <div class="skills-tabs" role="tablist" aria-label="Skill source">
        <button role="tab" aria-selected={filter() === "all"} onClick={() => setFilter("all")}>All <small>{skills()?.length ?? 0}</small></button>
        <For each={groups()}>{group => <button role="tab" aria-selected={filter() === group.source} onClick={() => setFilter(group.source)}>{group.title} <small>{group.count}</small></button>}</For>
      </div>
      <input type="search" aria-label="Search skills" placeholder="Search" value={query()} onInput={e => setQuery(e.currentTarget.value)} />
    </div>
    <Show when={!review()}><Show when={skills()} fallback={<p class="dim">Reading skills…</p>}>
      <Show when={shown().length} fallback={<p class="dim">No skills match.</p>}>
        <ul class="skills-list">
          <For each={shown()}>{skill => <li>
            <div class="skill-text">
              <b>{skill.name}</b>
              <span class="skill-tags">
                <span class="tag">{skill.source_title}</span>
                <span class="tag" data-state={skill.state}>{skill.state === "changed" ? "Changed since adopted" : skill.state[0].toUpperCase() + skill.state.slice(1)}</span>
                <Show when={skill.risk !== "low"}><span class="tag" data-risk={skill.risk}>{skill.risk} risk</span></Show>
              </span>
              <p>{skill.description || "No description."}</p>
              <Show when={skill.ignored.length}><p class="dim">Not supported in Eviq and ignored: {skill.ignored.join(", ")}.</p></Show>
              <Show when={skill.path}><code title={skill.path}>{skill.path}</code></Show>
            </div>
            <Show when={!own.has(skill.source) && skill.state !== "incompatible"}>
              <div class="skill-actions">
                <Show when={skill.state === "in use" || skill.state === "shadowed"} fallback={
                  <button class="primary" disabled={busy()} onClick={() => skill.risk === "low" ? adopt(skill) : setReview(skill)}>{skill.risk === "low" ? "Adopt" : "Review"}</button>
                }>
                  <button disabled={busy()} onClick={() => void request({ action: "reject", source: skill.source, name: skill.name }, `${skill.name} is no longer used.`)}>Stop using</button>
                </Show>
              </div>
            </Show>
          </li>}</For>
        </ul>
      </Show>
    </Show></Show>
    <Show when={review()}>{skill => <section class="skill-review" role="alertdialog" aria-labelledby="skill-review-title">
      <h3 id="skill-review-title">Review {skill().name} before adopting it</h3>
      <p>The audit rates this skill <b>{skill().risk} risk</b>. It reads the files only; it cannot prove a skill is safe.</p>
      <ul><For each={skill().evidence}>{line => <li><code>{line}</code></li>}</For></ul>
      <div class="modal-actions">
        <button ref={el => queueMicrotask(() => el.focus())} onClick={() => setReview(undefined)}>Cancel</button>
        <button class="danger" onClick={() => { adopt(skill(), true); setReview(undefined); }}>Adopt anyway</button>
      </div>
    </section>}</Show>
  </dialog>;
}
