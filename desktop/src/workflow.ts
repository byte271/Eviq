export type Ecosystem = "claude-code" | "codex" | "cursor" | "open-code" | "gemini-cli";

const ecosystems: ReadonlyMap<string, Ecosystem> = new Map([
  ["Claude Code", "claude-code"], ["Codex", "codex"], ["Cursor", "cursor"],
  ["OpenCode", "open-code"], ["Gemini CLI", "gemini-cli"],
]);

export function ecosystemFor(choice: string) { return ecosystems.get(choice); }

export function approvalLabel(profile: Ecosystem | undefined) {
  return profile === "codex" ? "On request" : profile === "claude-code" ? "Confirm changes" : undefined;
}

export function workflowCommand(profile: Ecosystem | undefined, input: string) {
  const [command, ...args] = input.trim().split(/\s+/);
  if (profile === "claude-code") {
    if (command === "/clear" && !args.length) return { action: "clear" } as const;
    if (command === "/resume" && args.length <= 1) return { action: "resume", id: args[0] } as const;
    if (command === "/permissions" && !args.length) return { action: "approvals" } as const;
  }
  if (profile === "codex") {
    if (command === "/approvals" && !args.length) return { action: "approvals" } as const;
    if (command === "/model" && args.length <= 1) return { action: "model", name: args[0] } as const;
  }
}

export function composerKey(profile: Ecosystem | undefined, event: Pick<KeyboardEvent, "key" | "altKey" | "shiftKey" | "ctrlKey" | "metaKey" | "isComposing">) {
  if (event.isComposing || event.metaKey) return;
  if (profile === "claude-code" && event.altKey && event.key === "Enter") return "newline";
  if (profile === "codex" && event.ctrlKey && !event.altKey && event.key.toLowerCase() === "j") return "newline";
  if (event.key === "Enter" && !event.altKey && !event.shiftKey && !event.ctrlKey) return "send";
}
