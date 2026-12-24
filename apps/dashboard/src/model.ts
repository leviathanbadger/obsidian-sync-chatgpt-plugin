export type Sample = [number, number | null];
export type Series = { labels: Record<string, string>; points: Sample[] };
export type Snapshot = {
  time: number;
  range: string;
  data: Record<string, Series[]>;
  failed: string[];
};
export const periods = { "1h": 3600, "6h": 21600, "24h": 86400, "7d": 604800 };
export const views = {
  overview: ["Overview", "grid-1x2"],
  tools: ["MCP tools", "terminal"],
  vaults: ["Vaults", "layers"],
  media: ["Media service", "collection-play"],
  redis: ["Redis", "database"],
  writer: ["Writer", "pencil-square"],
} as const;
export type View = keyof typeof views;
export type Period = keyof typeof periods;
