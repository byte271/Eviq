import { For, Show, type JSX } from "solid-js";
import { Icon, type IconName } from "./icons";
import Page, { Embedded } from "./page";
import "./settings.css";

export type Section = { id: string; label: string; icon: IconName; body: () => JSX.Element };

/** Everything that can be adjusted, in one place: a list of sections on the left, the chosen one on the right. */
export default function Settings(props: { sections: Section[]; at: string; pick: (id: string) => void; close: () => void }) {
  const open = () => props.sections.find(item => item.id === props.at) ?? props.sections[0];
  return <Page id="settings-title" class="settings-page" eyebrow="EVIQ" title="Settings" back={props.close}>
    <div class="settings">
      <nav aria-label="Settings sections">
        <For each={props.sections}>{item =>
          <button type="button" class="row nav" aria-current={open().id === item.id ? "page" : undefined} onClick={() => props.pick(item.id)}>
            <Icon name={item.icon} />{item.label}
          </button>}</For>
      </nav>
      <div class="settings-pane">
        <h3 class="settings-title">{open().label}</h3>
        <Embedded.Provider value={true}><Show when={open()} keyed>{now => now.body()}</Show></Embedded.Provider>
      </div>
    </div>
  </Page>;
}

/** One adjustable thing: what it is on the left, the control on the right. */
export function Setting(props: { name: string; hint?: string; children: JSX.Element }) {
  return <div class="setting">
    <div><b>{props.name}</b>{props.hint && <small>{props.hint}</small>}</div>
    <div class="setting-control">{props.children}</div>
  </div>;
}

export function Toggle(props: { label: string; on: boolean; set: (on: boolean) => void; disabled?: boolean }) {
  return <button type="button" role="switch" class="toggle" aria-label={props.label} aria-checked={props.on} disabled={props.disabled} onClick={() => props.set(!props.on)}>
    <i aria-hidden="true" /><span aria-hidden="true">{props.on ? "On" : "Off"}</span>
  </button>;
}
