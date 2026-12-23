# Prometheus monitoring

## Enable collection

The reader and Helm chart default to metrics off. To enable them, add this
top-level setting in the ignored `values.local.yaml` and run
`python tools/deploy.py` in Git Bash. The same setting works in a standalone
reader's `config.yaml`.

```yaml
metrics:
  enabled: true
```

The reader serves `GET /metrics` on a separate IPv4 listener on port 9091.
The chart creates the `obsidian-mcp-metrics` ClusterIP Service for the
`obsidian-mcp` release. **Any workload that can reach the port can read
these unauthenticated statistics.** Use a trusted cluster. Keep this port
out of the tunnel, Ingress and public port mappings. The MCP router and
probes remain on loopback in Helm. Redis keeps its private Unix socket.

The Service includes unready pods so a failed pull or stale index stays
observable. During initial Headless startup the reader hasn't started yet.
Expect `up{job="obsidian-mcp"}` to be zero until the reader starts. A
successful scrape alone does not mean every vault is ready.

The [media API](../docs/media-service.md) has an independent `/metrics`
on port 8080. Uncomment the `media-service` job in `prometheus.yaml`
to collect its queue and provider usage. Use `media_queued` for backlog
and `media_daily_images{profile="global"}` for all profiles combined.
Daily gauges reset at UTC midnight and may be absent before the first
reservation. Labels include public profile IDs. Avoid sensitive names.
The reader's Redis metrics cover its own cache only.

## Install separately

Run from the repository root in WSL. [prometheus.yaml](prometheus.yaml)
deploys one standalone Prometheus instance with its own 2 GiB claim. The
server scrapes the metrics Service in the same namespace every 15 seconds.
It keeps up to 15 days of history with a 1 GiB retention target, leaving
space for the write-ahead log. It requires no Kubernetes discovery, service
account token, vault mounts, credentials or Redis access.

```bash
kubectl --context docker-desktop -n mcp apply -f monitoring/prometheus.yaml
kubectl --context docker-desktop -n mcp rollout status deployment/obsidian-prometheus
kubectl --context docker-desktop -n mcp port-forward --address=127.0.0.1 deployment/obsidian-prometheus 9090:9090
```

Open [Prometheus](http://127.0.0.1:9090/) and check
[Targets](http://127.0.0.1:9090/targets). Press Ctrl+C to stop the forward.
The UI and query API bind to the Prometheus pod's loopback address only.
Collection continues without a forward. After changing the scrape config,
apply the manifest again and run
`kubectl --context docker-desktop -n mcp rollout restart deployment/obsidian-prometheus`.

For a repeatable check, run `python -B tests/prometheus.py` in Git Bash
after indexing and image processing settle. It opens a temporary local
forward, compares Prometheus with MCP diagnostics and waits for a fresh
scrape after one successful and one intentionally rejected tool call.
It requires the usual MCP forward on 8765.

## Queries

| Question | PromQL |
|---|---|
| Which vaults can serve reads? | `obsidian_mcp_vault_ready` |
| What did Sync report? | `obsidian_mcp_sync_state` |
| How long since the last complete scan? | `time() - obsidian_mcp_index_last_success_timestamp_seconds` |
| How many Markdown pages are indexed? | `obsidian_mcp_indexed_pages` |
| How many files including other searchable text? | `obsidian_mcp_indexed_files` |
| How many image embeds are waiting, failed, skipped or complete? | `obsidian_mcp_image_analysis_embeds` |
| How many provider attempts failed in an hour? | `increase(obsidian_mcp_image_provider_errors_total[1h])` |
| How many descriptions were reused in an hour? | `increase(obsidian_mcp_image_cache_hits_total[1h])` |
| Which tools ran in the past hour? | `sum by (tool, result) (increase(obsidian_mcp_tool_calls_total[1h]))` |
| What is the 95th percentile tool duration in seconds? | `histogram_quantile(0.95, sum by (le, tool) (rate(obsidian_mcp_tool_duration_seconds_bucket[15m])))` |
| Is Redis reachable and persisting writes? | `obsidian_mcp_redis_up * obsidian_mcp_redis_aof_last_write_ok` |
| What fraction of the configured Redis memory limit is used? | `obsidian_mcp_redis_memory_used_bytes / obsidian_mcp_redis_memory_max_bytes` |
| How many Redis keys exist? | `obsidian_mcp_redis_keys` |

- Vault labels are one-based positions in the sorted `list_vaults` result.
  Adding, removing or renaming a vault can change the mapping. Keep that
  in mind when comparing historical samples. Tool calls without an explicit
  vault use `global`. Invalid names fall into `unknown`. Labels exclude note
  content, paths, queries, raw errors and vault names.
- Tool counters include completed MCP calls from all clients, including
  smoke tests. A successful bulk call can still contain individual read
  errors. Tool counters and latency series appear on first use.
- Embed gauges follow `get_sync_status`. Repeated references count separately.
  Cache hits include periodic local image rechecks. Provider attempts count
  worker calls, including errors, and do not measure billable tokens.
- Reader counters reset on reader restart. Redis counters reset with Redis.
  Redis metrics include keyspace hits and misses, evictions, client count
  and processed commands across the entire instance. Probes and scrapes
  contribute commands. When Redis is disabled its series are absent. If
  querying Redis fails, `obsidian_mcp_redis_up` drops to zero and other
  Redis statistics disappear until recovery.

## Stop monitoring

To remove Prometheus while retaining its data, run the following in WSL.

```bash
kubectl --context docker-desktop -n mcp delete deployment/obsidian-prometheus configmap/obsidian-prometheus
```

The `obsidian-prometheus` PVC survives this command. Deleting the entire
manifest would also delete the claim. To close the reader's metrics port
and remove its Service, set `metrics.enabled` to `false` and redeploy the
reader. The two deployments have independent lifecycles.
