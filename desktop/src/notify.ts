import { getCurrentWindow } from "@tauri-apps/api/window";

let audio: AudioContext | undefined;

export type Moment = "done" | "approval" | "error";
const tunes: Record<Moment, number[]> = { done: [660, 880], approval: [880, 880], error: [520, 390] };

/** A short tone for each moment: rising when done, repeated when waiting, falling on an error. */
export function chime(moment: Moment) {
  try {
    audio ??= new AudioContext();
    const start = audio.currentTime;
    tunes[moment].forEach((pitch, at) => {
      const tone = audio!.createOscillator();
      const level = audio!.createGain();
      const from = start + at * 0.13;
      tone.frequency.value = pitch;
      level.gain.setValueAtTime(0.0001, from);
      level.gain.exponentialRampToValueAtTime(0.12, from + 0.02);
      level.gain.exponentialRampToValueAtTime(0.0001, from + 0.22);
      tone.connect(level).connect(audio!.destination);
      tone.start(from);
      tone.stop(from + 0.24);
    });
  } catch { /* No audio device: stay silent. */ }
}

/** Asks the system to draw attention to the window (a flashing taskbar button, a bouncing dock icon) when it is in the background. */
export function attention() {
  if (document.hasFocus()) return;
  try { void getCurrentWindow().requestUserAttention(2).catch(() => {}); } catch { /* Not in the desktop shell. */ }
}
