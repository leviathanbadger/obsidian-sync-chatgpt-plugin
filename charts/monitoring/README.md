# Monitoring

The `monitoring` Helm release collects metrics from independent applications.
It runs Prometheus and the optional Pulse dashboard in the same pod.
Both listen only on pod loopback. No Ingress, Kubernetes API access, service account token,
application credentials, vault or Redis mounts are required.

## Install or upgrade

On Windows, run `python tools/deploy_monitoring.py` from the repository root.
This reads `monitoring.values.local.yaml` when present. With that file present,
the regular `python tools/deploy.py` command also includes monitoring after
the application releases. Use `--check` on either command to validate first.
For a previous manifest deployment, migrate the history before enabling the chart.
The deployer builds the dashboard with Docker and supplies an image-specific
tag to Helm. Set `dashboard.enabled: false` for Prometheus alone or override
`dashboard.image` to use your own prebuilt image. Both options skip that build.

Alternatively, run from the repository root in WSL with Helm and the Docker Desktop context.
The defaults in [values.yaml](values.yaml) scrape the Obsidian reader and
the media service in the same namespace every 15 seconds. Installations
without one of these endpoints can disable its job below.

**If you already have the old manifest deployment, migrate its claim first**
using the [migration steps](#migrate-the-old-manifest) below.

```bash
docker build -t monitoring-dashboard:local apps/dashboard
helm upgrade --install monitoring charts/monitoring \
  --kube-context docker-desktop --namespace mcp --create-namespace --wait
```

Prometheus uses a dedicated 2 GiB claim by default. Retention is 15 days
or 1 GB, whichever is reached first. Allow space for the write-ahead log.
Set `prometheus.storage` when provisioning. To attach an external, dedicated
claim in the same namespace, set `prometheus.existingClaim`. Use a single
writer for each data directory. The chart uses the Recreate strategy.

## Open the dashboard

```bash
kubectl --context docker-desktop -n mcp port-forward --address=127.0.0.1 deployment/monitoring-prometheus 8080:8080
```

Open [Pulse](http://127.0.0.1:8080/) and leave the forward running while
you use it. Choose an hour, six hours, a day or a week. Click a legend to
hide a series. Auto refresh runs every 30 seconds while the tab is visible.
Pausing refresh leaves the current snapshot on screen.

- **Overview** shows reader traffic, latency, indexed pages, Redis memory
  and scrape health. The colored bars show the worst scrape result in each
  interval. The status alongside them uses the current sample.
- **MCP tools** filters calls, errors and latency by reader tool. Call counts
  use Prometheus counter increases, which can be fractional. Rate windows
  span at least four scrape intervals. Missing samples leave gaps.
- **Vaults** shows index freshness, Sync and analysis states. Vault numbers
  follow the reader's sorted vault list.
- **Media service** shows jobs, queues, video tokens, cache reuse and reader
  analysis attempts. Finished jobs include failures.
- **Redis** shows memory, keys, persistence, evictions and command rates.
- **Writer** and provider costs are placeholders pending additional metrics.

The dashboard serves bundled assets and a fixed set of queries. It has no
credentials, storage mounts or arbitrary PromQL endpoint. Keep the port
forward on loopback. Users with access can see job and instance labels.
Changing the dashboard image also restarts Prometheus because they share
a pod. The existing history stays on the Prometheus PVC.

For [local development and tests](../../apps/dashboard/README.md), run the
dashboard separately against a loopback forward to Prometheus.

## Configure scrape jobs

Save overrides in the ignored `monitoring.values.local.yaml`. With raw Helm pass
`-f monitoring.values.local.yaml` on **every** install and upgrade that
uses them. Helm merges jobs by name. Each target is a host and port.
Applications in another namespace can use a service DNS name. The default
scheme is HTTP and path is `/metrics`. A changed scrape configuration
automatically replaces the Prometheus pod during upgrade.

```yaml
prometheus:
  jobs:
    media-service:
      enabled: false  # Until the separate release is installed
    example:
      targets: ["example.other-namespace.svc:9100"]
      path: /stats
      scheme: http
```

Remove the example unless that endpoint exists. Only configure trusted
metrics targets. Job names, target addresses and labels are visible in
Prometheus and the configuration is stored in a ConfigMap.

## Migrate the old manifest

The old `obsidian-prometheus` Deployment, ConfigMap and PVC were managed
with kubectl. Back up the claim. Keep the existing PVC outside Helm by
adding the following to `monitoring.values.local.yaml`. Merge this with any
custom scrape jobs, preserving the names of jobs whose history you want to query.

```yaml
prometheus:
  existingClaim: obsidian-prometheus
```

Stop the previous writer and confirm its pod is gone before the first install.
This introduces a brief gap in collection.

```bash
kubectl --context docker-desktop -n mcp get pvc obsidian-prometheus
kubectl --context docker-desktop -n mcp scale deployment/obsidian-prometheus --replicas=0
kubectl --context docker-desktop -n mcp wait --for=delete pod \
  -l app.kubernetes.io/name=obsidian-prometheus --timeout=120s
helm upgrade --install monitoring charts/monitoring \
  --kube-context docker-desktop --namespace mcp --wait -f monitoring.values.local.yaml
```

Check historical samples and live targets. Once satisfied, remove just the
old workload and ConfigMap. Keep the PVC and the `existingClaim` override.

```bash
kubectl --context docker-desktop -n mcp delete deployment/obsidian-prometheus configmap/obsidian-prometheus
```

To roll back before cleanup, uninstall the monitoring release, wait for its
pod to terminate and scale the original Deployment back to one replica.
Never delete the original PVC while it holds the monitoring data.

## Verify collection

```bash
kubectl --context docker-desktop -n mcp port-forward --address=127.0.0.1 deployment/monitoring-prometheus 9090:9090
```

Check [Targets](http://127.0.0.1:9090/targets) and query `up` in
[Prometheus](http://127.0.0.1:9090/). Ctrl+C closes the local forward.
Collection continues in the cluster.

From Git Bash, `python -B tests/prometheus.py` checks live scrapes using
a temporary Prometheus forward. The reader check needs the usual MCP
forward on 8765. It compares fresh samples with MCP diagnostics and makes
a successful and an intentionally rejected call. Use `--skip-reader`
or `--skip-media` for a disabled job. Use `--release` for a custom
monitoring release name. `python -B tests/helm_monitoring.py` instead
creates temporary releases with synthetic data, verifies both applications,
changes targets and checks that history survives uninstall and PVC reuse.

## Media service

The [media API](../../docs/media-service.md) exposes `/metrics` on port 8080.
Provider usage is aggregated across consumers. Daily gauges reset at UTC
midnight and may be absent before the first reservation. Labels include
public profile IDs. Avoid sensitive names.

## Obsidian reader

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
probes remain on loopback in Helm. The reader collects Redis statistics through the authenticated cluster-only Service.

The Service includes unready pods so a failed pull or stale index stays
observable. During initial Headless startup the reader hasn't started yet.
Expect `up{job="obsidian-mcp"}` to be zero until the reader starts. A
successful scrape alone does not mean every vault is ready.

## Queries

| Question | PromQL |
|---|---|
| Which jobs are healthy? | `up` |
| How many media jobs are queued or running? | `media_queued + media_running` |
| How many media jobs failed in the past hour? | `increase(media_failures_total[1h])` |
| How many image attempts were reserved today across all profiles? | `media_daily_images{profile="global"}` |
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

```bash
helm uninstall monitoring --kube-context docker-desktop --namespace mcp --wait
```

Helm retains generated storage. To reuse it, set `prometheus.existingClaim`
to the retained claim name (normally `monitoring-prometheus`) on reinstall.
Externally supplied claims stay outside the release. Uninstalling monitoring
leaves applications and their metrics endpoints running. To remove the
reader metrics Service separately, set `metrics.enabled` to `false` and
redeploy the reader.
