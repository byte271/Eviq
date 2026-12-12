export function selectKey(key: string, expanded: boolean, current: number, count: number) {
  switch (key) {
    case "Tab": return { action: "blur" } as const;
    case "Escape": return expanded ? { action: "dismiss" } as const : undefined;
    case "Enter":
    case " ": return { action: expanded ? "choose" : "move", index: current } as const;
    case "ArrowDown": return { action: "move", index: expanded ? Math.min(count - 1, current + 1) : current } as const;
    case "ArrowUp": return { action: "move", index: expanded ? Math.max(0, current - 1) : current } as const;
    case "Home": return { action: "move", index: 0 } as const;
    case "End": return { action: "move", index: count - 1 } as const;
  }
}
