import { For, Show, createSignal } from "solid-js";
import "./approval.css";

export type Question = { question: string; options: string[]; multiple: boolean };
export type Ask = { id: number; questions: Question[] };

/** The answer Eviq receives for one question: the chosen options, then anything typed. */
export function answerText(chosen: string[], typed: string): string {
  const note = typed.trim();
  const picked = chosen.join(", ");
  return picked && note ? `${picked}; ${note}` : picked || note;
}

export function QuestionCard(props: { card: Ask; answer: (answers: string[] | null) => void }) {
  const [chosen, setChosen] = createSignal<string[][]>(props.card.questions.map(() => []));
  const [typed, setTyped] = createSignal<string[]>(props.card.questions.map(() => ""));
  const pick = (q: number, option: string, multiple: boolean) => setChosen(old => old.map((list, i) => {
    if (i !== q) return list;
    if (!multiple) return list[0] === option ? [] : [option];
    return list.includes(option) ? list.filter(item => item !== option) : [...list, option];
  }));
  const type = (q: number, text: string) => setTyped(old => old.map((value, i) => i === q ? text : value));
  const answers = () => props.card.questions.map((_, i) => answerText(chosen()[i], typed()[i]));
  const ready = () => answers().some(answer => answer.length > 0);
  const send = () => { if (ready()) props.answer(answers()); };
  return <article class="approval question" aria-label="Eviq has a question">
    <div class="approval-header"><span class="eyebrow">{props.card.questions.length > 1 ? `${props.card.questions.length} QUESTIONS` : "QUESTION"}</span></div>
    <For each={props.card.questions}>{(q, i) =>
      <section class="question-item">
        <h3>{q.question}</h3>
        <Show when={q.options.length}>
          <div class="question-options" role={q.multiple ? "group" : "radiogroup"} aria-label={q.question}>
            <For each={q.options}>{option =>
              <button type="button" role={q.multiple ? "checkbox" : "radio"} aria-checked={chosen()[i()].includes(option)}
                classList={{ chosen: chosen()[i()].includes(option) }} onClick={() => pick(i(), option, q.multiple)}>{option}</button>
            }</For>
          </div>
        </Show>
        <input class="question-text" aria-label={q.options.length ? "Another answer" : "Your answer"} placeholder={q.options.length ? "Or type another answer" : "Type your answer"}
          value={typed()[i()]} onInput={e => type(i(), e.currentTarget.value)}
          onKeyDown={e => { if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); send(); } }} />
      </section>
    }</For>
    <div class="actions">
      <button type="button" onClick={() => props.answer(null)}>Skip</button>
      <button type="button" class="primary" disabled={!ready()} onClick={send}>Send answer{props.card.questions.length > 1 ? "s" : ""}</button>
    </div>
  </article>;
}
