import { periods, type Period, type View } from "./src/model.ts";

export interface Query {
  expr: string;
  history: boolean;
}
const now = (expr: string): Query => ({ expr, history: false });
const history = (expr: string): Query => ({ expr, history: true });

export function queries(
  view: View,
  period: Period,
  interval: number,
): Record<string, Query> {
  const step = periods[period] / 120;
  const window = Math.max(4 * interval, step * 2);
  const rate = (metric: string) => "rate(" + metric + "[" + window + "s])";
  const increase = (metric: string) =>
    "increase(" + metric + "[" + period + "])";
  const m = "obsidian_mcp_";
  const calls = m + "tool_calls_total";
  const duration = m + "tool_duration_seconds_bucket";
  const p95 = (group = "") =>
    "1000 * histogram_quantile(0.95, sum by (le" +
    group +
    ") (" +
    rate(duration) +
    "))";
  const traffic = {
    calls: history("60 * sum by (result) (" + rate(calls) + ")"),
    totals: now("sum by (tool, result) (" + increase(calls) + ")"),
    latency: history(p95()),
  };
  const pages = history("sum(" + m + "indexed_pages)");
  const memory = history("sum(" + m + "redis_memory_used_bytes) / 1048576");
  const images = now("sum by (state) (" + m + "image_analysis_embeds)");
  const videos = now("sum by (state) (" + m + "video_analysis_videos)");
  const pipeline = {
    queued: history("sum(media_queued)"),
    running: history("sum(media_running)"),
  };
  switch (view) {
    case "overview":
      return {
        ...traffic,
        pages,
        memory,
        queued: pipeline.queued,
        targets: history(
          "min_over_time(up[" + Math.max(interval * 2, step * 2) + "s])",
        ),
        current: now("up"),
        ready: now(m + "vault_ready"),
        redis: now(m + "redis_up"),
      };
    case "tools":
      return {
        ...traffic,
        toolLatency: now(p95(", tool")),
        scope: now("sum by (vault) (" + increase(calls) + ")"),
      };
    case "vaults":
      return {
        ready: now(m + "vault_ready"),
        sync: now(m + "sync_state"),
        byVault: history(m + "indexed_pages"),
        files: now(m + "indexed_files"),
        age: now("time() - " + m + "index_last_success_timestamp_seconds"),
        stale: now(m + "index_stale"),
        images,
        videos,
        permanent: now("sum(" + m + "image_analysis_failed_permanently)"),
      };
    case "media":
      return {
        ...pipeline,
        ...Object.fromEntries(
          [
            "image_provider_attempts",
            "image_provider_errors",
            "image_cache_hits",
            "video_provider_attempts",
            "video_analysis_provider_attempts",
            "video_analysis_cache_hits",
          ].map((k) => [
            k,
            history("60 * sum(" + rate(m + k + "_total") + ")"),
          ]),
        ),
        completed: history("60 * sum(" + rate("media_completed_total") + ")"),
        failures: history("60 * sum(" + rate("media_failures_total") + ")"),
        ...Object.fromEntries(
          [
            "completed",
            "failures",
            "cache_hits",
            "deduplicated",
            "promoted",
            "video_tokens",
          ].map((k) => [
            "total_" + k,
            now("sum(" + increase("media_" + k + "_total") + ")"),
          ]),
        ),
        images,
        videos,
      };
    case "redis":
      return {
        memory,
        redis: now(m + "redis_up"),
        aof: now(m + "redis_aof_last_write_ok"),
        limit: now("sum(" + m + "redis_memory_max_bytes) / 1048576"),
        keys: history("sum(" + m + "redis_keys)"),
        clients: history("sum(" + m + "redis_connected_clients)"),
        hits: history("sum(" + rate(m + "redis_keyspace_hits_total") + ")"),
        misses: history("sum(" + rate(m + "redis_keyspace_misses_total") + ")"),
        commands: history(
          "sum(" + rate(m + "redis_commands_processed_total") + ")",
        ),
        evictions: now("sum(" + increase(m + "redis_evicted_keys_total") + ")"),
      };
    case "writer":
      return {};
  }
}
