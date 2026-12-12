/** The provider and model catalogue shipped with the app (from models.dev, MIT). It is loaded on demand and never fetched. */
export type Model = { id: string; name: string; context: number; reasoning: boolean; input?: number; output?: number };
export type Entry = { id: string; name: string; kind: "anthropic" | "openai" | "custom"; api?: string; doc?: string; local?: boolean; models: Model[] };
type Row = [string, string | 0, number, 0 | 1, number?, number?];
type Raw = Omit<Entry, "models"> & { models: Row[] };

let loaded: Promise<Entry[]> | undefined;

export function catalogue(): Promise<Entry[]> {
  loaded ??= import("./catalogue.json").then(mod => (mod.default as unknown as Raw[]).map(item => ({
    ...item,
    models: item.models.map(([id, name, context, reasoning, input, output]) => ({ id, name: name || id, context, reasoning: !!reasoning, input, output })),
  })));
  return loaded;
}

/** "128K context · $3 / $15 per 1M tokens" */
export function describe(model: Model) {
  const context = model.context >= 1_000_000 ? `${+(model.context / 1_000_000).toFixed(1)}M` : model.context ? `${Math.round(model.context / 1000)}K` : "";
  const price = model.input !== undefined ? `$${+model.input.toFixed(2)} / $${+(model.output ?? 0).toFixed(2)} per 1M tokens` : "";
  return [context && `${context} context`, model.reasoning ? "reasoning" : "", price].filter(Boolean).join(" · ");
}
