export function outputLines(tool: string, content: string): { number?: string; text: string }[] {
  const lines = content.replace(/\r?\n$/, "").split(/\r?\n/);
  return lines.map(text => {
    const anchor = tool === "edit" || tool === "read" ? /^([1-9]\d*):[0-9a-f]{3}\|(.*)$/.exec(text) : null;
    return anchor ? { number: anchor[1], text: anchor[2] } : { text };
  });
}
