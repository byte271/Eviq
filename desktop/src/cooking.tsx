import { type JSX, Show, createEffect, createSignal, onCleanup, onMount } from "solid-js";
import "./cooking.css";

export type Kitchen = "thinking" | "looking" | "cooking" | "waiting" | "served" | "trouble";
type Act = "stand" | "walk" | "roll" | "slide" | "sit" | "nap" | "peek" | "wave" | "hop";

const labels: Record<Kitchen, string> = {
  thinking: "Thinking…",
  looking: "Looking around…",
  cooking: "Cooking…",
  waiting: "Waiting on you…",
  served: "Served.",
  trouble: "Something burned.",
};

const lookups = new Set(["read", "search", "grep", "glob", "list", "outline", "recall", "web", "fetch", "browser", "diag"]);

export function kitchenState(input: { approval: boolean; done: boolean; failed?: boolean; streaming: boolean; running?: string; started: boolean }): Kitchen {
  if (input.failed) return "trouble";
  if (input.done) return "served";
  if (input.approval) return "waiting";
  if (input.running) return lookups.has(input.running) ? "looking" : "cooking";
  return input.streaming || input.started ? "cooking" : "thinking";
}

const ink = "#33302e";
const cream = "#f6f2ec";
const orange = "#ff994f";

export function Penguin() {
  return <svg class="chef" viewBox="0 0 64 56" aria-hidden="true">
    <ellipse class="chef-shadow" cx="26" cy="53" rx="15" ry="1.800" />
    <g class="chef-all">
      <g class="chef-feet" fill={orange}>
        <ellipse class="foot foot-l" cx="19.500" cy="51" rx="5" ry="2.200" />
        <ellipse class="foot foot-r" cx="32.500" cy="51" rx="5" ry="2.200" />
      </g>
      <g class="chef-body">
        <path class="wing wing-l" d="M10.500 30c-4.200 2.600-5.800 7.400-4.400 11.600 3.400-.9 6-3.700 6.800-7.200z" fill={ink} />
        <path d="M26 9C14.500 9 7 18 7 31c0 12.500 7.800 20.500 19 20.500S45 43.500 45 31C45 18 37.500 9 26 9z" fill={ink} />
        <path d="M26 21.500c-3-3.600-9-3.300-11.600.9-2.900 4.700-3.100 11.700-1.300 17.300C15 45.300 19.800 49 26 49s11-3.700 12.900-9.300c1.800-5.600 1.600-12.600-1.300-17.300-2.600-4.200-8.600-4.500-11.600-.9z" fill={cream} />
        <g class="chef-face">
          <g class="chef-eyes">
            <g class="chef-eye"><ellipse cx="19.500" cy="28" rx="2.700" ry="3.100" fill="#161413" /><circle cx="20.500" cy="26.700" r="1" fill="#fff" /></g>
            <g class="chef-eye"><ellipse cx="32.500" cy="28" rx="2.700" ry="3.100" fill="#161413" /><circle cx="33.500" cy="26.700" r="1" fill="#fff" /></g>
          </g>
          <g class="chef-shut" fill="none" stroke="#161413" stroke-width="1.500" stroke-linecap="round">
            <path d="M17 28.500c1.600 1.500 3.400 1.500 5 0" /><path d="M30 28.500c1.600 1.500 3.400 1.500 5 0" />
          </g>
          <ellipse class="blush" cx="15" cy="33.200" rx="2.700" ry="1.700" fill="#ff8f8a" />
          <ellipse class="blush" cx="37" cy="33.200" rx="2.700" ry="1.700" fill="#ff8f8a" />
          <path class="beak" d="M22.800 31.600c1-1 5.400-1 6.400 0 .5.500-1.600 3.600-3.200 3.600s-3.700-3.100-3.200-3.600z" fill={orange} />
          <path class="sweat" d="M40.500 20.500c1.300 1.800 1.900 2.900 1.900 3.700a1.900 1.900 0 0 1-3.800 0c0-.8.600-1.900 1.900-3.700z" fill="#9fd4ff" />
        </g>
        <g class="chef-hat" fill={cream}>
          <circle cx="19.500" cy="6.800" r="4.400" /><circle cx="26" cy="4.800" r="5" /><circle cx="32.500" cy="6.800" r="4.400" />
          <rect x="17" y="7" width="18" height="6.500" rx="2" />
        </g>
        <g class="chef-arm">
          <path class="wing wing-r" d="M41.500 30c4.200 2.600 5.800 7.400 4.400 11.600-3.400-.9-6-3.700-6.800-7.200z" fill={ink} />
          <g class="chef-pan">
            <path d="M44.500 37.500h5" stroke="#8d867f" stroke-width="2.400" stroke-linecap="round" />
            <path d="M48.500 35.500h14.500l-1.700 4.600a1.700 1.700 0 0 1-1.600 1.100h-7.900a1.700 1.700 0 0 1-1.600-1.100z" fill="#cfc9c2" />
            <g class="chef-food">
              <circle class="bit bit-a" cx="52.500" cy="33.400" r="1.900" fill={orange} />
              <rect class="bit bit-b" x="54.800" y="31.600" width="3.200" height="3.200" rx=".8" fill="#96d7a8" />
              <circle class="bit bit-c" cx="59.600" cy="33.600" r="1.500" fill={cream} />
            </g>
            <g class="chef-steam" fill="none" stroke="#96908a" stroke-width="1.200" stroke-linecap="round">
              <path d="M53 29.500c-1.300-1.600 1.300-2.700 0-4.300" /><path d="M58 29.500c-1.300-1.600 1.300-2.700 0-4.300" />
            </g>
            <g class="chef-smoke" fill="#6b6661"><circle cx="54" cy="30" r="2.400" /><circle cx="57.500" cy="27" r="3" /><circle cx="54.500" cy="23.500" r="2.200" /></g>
          </g>
          <g class="chef-plate">
            <ellipse cx="54" cy="35.500" rx="7.500" ry="1.800" fill="#cfc9c2" />
            <path d="M48.500 35a5.500 5.500 0 0 1 11 0z" fill={orange} />
            <path class="sparkle" d="M60.500 22l.9 2.300 2.300.9-2.300.9-.9 2.300-.9-2.300-2.300-.9 2.300-.9z" fill="#ffd9a8" />
          </g>
        </g>
        <g class="chef-zzz" fill="none" stroke="#bcb6af" stroke-width="1.300" stroke-linecap="round" stroke-linejoin="round">
          <path class="z z-a" d="M42 16h3.500L42 20h3.500" /><path class="z z-b" d="M48 8.500h4.500L48 13.500h4.500" />
        </g>
        <g class="chef-think" fill="#bcb6af"><circle class="dot dot-a" cx="44" cy="17" r="1.300" /><circle class="dot dot-b" cx="48.500" cy="12.500" r="1.800" /><circle class="dot dot-c" cx="54.500" cy="7.500" r="2.500" /></g>
      </g>
    </g>
  </svg>;
}

const size = 46;

/** The penguin that lives on the composer's top edge: it wanders while idle and cooks while Eviq works. */
export function Mascot(props: { state?: Kitchen; typing: boolean; children?: JSX.Element }) {
  const [said, setSaid] = createSignal(false);
  const away = (event: PointerEvent) => { if (!track?.contains(event.target as Node)) setSaid(false); };
  window.addEventListener("pointerdown", away);
  onCleanup(() => window.removeEventListener("pointerdown", away));
  const [x, setX] = createSignal(10);
  const [act, setAct] = createSignal<Act>("stand");
  const [flip, setFlip] = createSignal(false);
  const [span, setSpan] = createSignal(0);
  let track: HTMLDivElement | undefined;
  let timer = 0;
  let quiet = 0;
  const calm = () => window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  function travel(kind: "walk" | "roll" | "slide", to: number) {
    const distance = Math.abs(to - x());
    const speed = kind === "walk" ? 42 : kind === "roll" ? 120 : 150;
    const time = Math.max(500, distance / speed * 1000);
    setFlip(to < x()); setSpan(time); setAct(kind); setX(to);
    return time;
  }

  function next() {
    clearTimeout(timer);
    if (props.state || calm()) return;
    if (said()) { setAct("wave"); timer = window.setTimeout(next, 1500); return; }
    const room = Math.max(0, (track?.clientWidth ?? 0) - size - 10);
    const roll = Math.random();
    let wait = 2600 + Math.random() * 2400;
    quiet += 1;
    if (props.typing) { setAct("peek"); wait = 1800; }
    else if (quiet > 9 && roll < .5) { setAct("nap"); wait = 9000; quiet = 4; }
    else if (roll < .34) wait = travel("walk", 10 + Math.random() * room) + 500;
    else if (roll < .46) wait = travel("roll", 10 + Math.random() * room) + 400;
    else if (roll < .58) wait = travel("slide", x() < room / 2 ? room : 10) + 600;
    else if (roll < .74) { setAct("sit"); wait = 4200; }
    else if (roll < .84) { setAct("wave"); wait = 1900; }
    else if (roll < .92) { setAct("hop"); wait = 1100; }
    else setAct("stand");
    timer = window.setTimeout(() => { if (!props.state) setAct("stand"); timer = window.setTimeout(next, 700 + Math.random() * 1600); }, wait);
  }

  createEffect(() => {
    if (props.state) {
      clearTimeout(timer); quiet = 0;
      setFlip(false); setSpan(Math.max(300, x() * 4)); setAct("stand"); setX(10);
    } else timer = window.setTimeout(next, 2200);
  });
  createEffect(() => {
    if (props.typing && !props.state && (act() === "stand" || act() === "sit" || act() === "nap")) { quiet = 0; next(); }
  });
  onMount(() => { timer = window.setTimeout(next, 1800); });
  onCleanup(() => clearTimeout(timer));

  return <div class="mascot-track" ref={track}>
    <div class="mascot" role="button" tabindex="0" aria-label="What Eviq is doing" aria-expanded={said()}
      onClick={() => setSaid(value => !value)} onKeyDown={e => { if (e.key === "Enter" || e.key === " ") { e.preventDefault(); setSaid(value => !value); } if (e.key === "Escape" && said()) { e.stopPropagation(); setSaid(false); } }}
      data-state={props.state ?? "idle"} data-act={props.state ? undefined : act()} classList={{ flip: flip() }}
      style={{ transform: `translateX(${x()}px)`, "transition-duration": `${span()}ms` }}>
      <div class="mascot-turn"><Penguin /></div>
      <Show when={said()}><div class="bubble" role="status" onClick={e => e.stopPropagation()}>{props.children}</div></Show>
    </div>
    <span class="cooking-label" data-state={props.state ?? "idle"} role="status">{props.state ? labels[props.state] : ""}</span>
  </div>;
}
