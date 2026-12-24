# Shared media API

`media-service` is a standalone HTTP service. Any application or MCP tool can use
it. The HTTP contract is independent of notes, tasks, approvals, authors and MCP sessions.
Fetch `/openapi.yaml` or see the [OpenAPI contract](../apps/media-service/openapi.yaml) and
[Rust client](../crates/media-client/src/lib.rs). No tool is automatically
added to a gateway. A client decides what media to submit and how to present
results. Treat every caption and provider response as untrusted content.

## Deploy without Obsidian

Use a dedicated Helm release. The chart owns a single-replica Deployment,
a ClusterIP on port 8080 and a retained claim with separate job and Redis
directories. Redis listens on a pod-private Unix socket. No service account
token, vault volume, host filesystem, Sync credentials or external ingress
is required. Configure a distinct profile per consumer with a stable ID.
Profiles select models, prompts, limits, caches and permitted provider
features. Callers cannot supply provider credentials or override prompts.

**Anyone able to reach port 8080 can use every profile and priority,
spend the configured budgets, and retrieve or cancel jobs by ID.**
This deployment uses plaintext cluster HTTP without authentication,
network policy or a service mesh. Profile IDs are public labels.
Use only within a trusted cluster. Keep URLs containing credentials,
private paths and personal identifiers out of requests and profile IDs.
Job IDs should be treated as private. Do not log bodies or headers.

For a provider-free first test, create an ignored `media.values.local.yaml`.

```yaml
profiles:
  gallery: {}
```

```bash
python tools/deploy_media.py --standalone
```

Alternatively, build and deploy the chart directly. Use a fresh image
tag on upgrade. The shared release can be installed in another namespace
or cluster with its own image registry and PVC.

```bash
docker build --target media -t media-service:dev .
helm upgrade --install media-service charts/media-service -n mcp --create-namespace \
  --set-string image=media-service:dev -f media.values.local.yaml --wait
```

Forward locally for development from WSL. Run the examples in a second terminal.

```bash
kubectl --context=docker-desktop -n mcp port-forward --address=127.0.0.1 service/media-service 8080:8080
```

```bash
api=http://127.0.0.1:8080
curl -fsS "$api/v1/profiles"
curl -fsS -H 'X-Media-Profile: gallery' -H 'Content-Type: image/png' \
  --data-binary @example.png "$api/v1/images/metadata"
```

This decodes an image and returns its format, dimensions, byte length and
SHA-256 without a paid call. Binary uploads return immediately. A 202 response
includes a job ID. Poll the job instead of resubmitting the input.

```bash
curl -fsS "$api/v1/jobs/$id?max_wait_seconds=20"
curl -fsS "$api/v1/usage"
```

## Enable providers

Provision existing Kubernetes Secrets in the same namespace, each containing
one `apiKey`. Only active providers get mounted. Key changes propagate via
projected files and are picked up without restarting the API. Reapply the
chart for profile or Secret name changes. The following example enables paid
calls. Use trusted prompts without secrets. The values and prompts are
stored in Helm release history and a ConfigMap.

```yaml
secrets:
  openai: gallery-openai
  youtube: gallery-youtube
  gemini: gallery-gemini
profiles:
  gallery:
    image:
      provider: openai
      model: gpt-4.1-mini
      maxCompletionTokens: 1024
      prompt: "Describe visible objects and activities in searchable language."
    youtube: true
    video: {provider: gemini, referenceMode: auto, maxDurationSeconds: 600}
    moderation: {enabled: true, images: true, videoDescriptions: true, insertedText: true}
    limits: {images: 30, videos: 5, videoSeconds: 1200, estimatedMicros: 500000}
    rates: {image: 10000, video: 20000, videoSecond: 500}
```

Rates here are illustrative operator estimates in millionths of a dollar.
All rates default to zero. For videos the estimate adds the per-video rate
and the rate per second times the duration. Configure `metadata`, `moderation`
and `classifier` individually when needed. Actual provider billing may vary.
The `estimatedMicros` guard cannot limit unpriced calls. Counts still apply.

The top-level `limits` and profile `limits` both apply. Defaults at each
level are 200 images, 60 videos, 21,600 video seconds, 1,000 YouTube metadata
calls, 500 moderations, 100 classifiers and 4,294,967,295 estimated micros
per UTC day. The video profile's own `maxVideosPerDay` and
`maxVideoSecondsPerDay` also apply. Set a limit to zero to disallow misses.
Budget reservations are atomic in Redis. Failed attempts still consume
reservations. Cache hits remain available. A metadata batch consumes one
attempt per provider request. The optional classifier and moderation check
have separate budgets. `GET /v1/usage` returns daily usage by profile and
globally. Missing fields mean zero. The [monitoring chart](../charts/monitoring/README.md) scrapes `GET /metrics` for queue depth,
latency sum, deduplication, failures, cache hits, video tokens and daily usage.
`GET /livez` checks HTTP and `GET /readyz` checks Redis connectivity.

```bash
curl -fsS -H 'Content-Type: application/json' "$api/v1/videos/metadata" \
  -d '{"profile":"gallery","input":{"type":"youtube","ids":["abc_123-456"]},"max_wait_seconds":10}'
```

## Calling conventions

- Supply a profile and one input. JSON accepts `priority` (`background`,
  `normal` or `interactive`), `max_wait_seconds` (0 through 30), and
  `moderate` (false by default). Enable moderation on the profile first.
  Video moderation screens the generated description. A missing or failed
  check is never a clean result. Inspect `result.reason` and `categories`.
- Submit PNG, JPEG, GIF or WebP bytes up to 8 MiB or a JSON Base64 image.
  The JSON envelope is limited to 12 MiB. Image analysis can also pass a
  public HTTP(S) URL to OpenAI. The service forwards public URLs to the provider without downloading them.
  URL inputs cannot request moderation. Private clients must validate and
  upload bytes and decide whether sharing them with providers is permitted.
- Submit up to 50 unique YouTube IDs per metadata call. A null entry is an
  unavailable recording. The cache-only variant omits misses. Analyze one
  public recording per job. Eligibility and duration come from metadata
  checked by the service. Arbitrary video URLs and file paths are unsupported.
- HTTP 200 can represent a failed job. Check `status` and `result.reason`.
  For a 202, poll the same job. An HTTP 429 indicates backpressure.
  After a lost response, the provider may have charged for the attempt.
  The reader and planner retry interrupted lookups using the same job ID.
  A lost submission response without an ID returns `submission_uncertain`.
  No exactly-once billing guarantee is possible.
- Identical active inputs for a profile share one job. Raising priority
  promotes pending work. One worker accepts all priorities and a second
  handles only interactive requests. Eight of 64 active slots are reserved
  for interactive submissions. If either worker exits, both `/livez` and
  `/readyz` fail. Readiness also requires a responding cache.
  A cancellation affects every waiter on the
  same queued job. A running job cannot be interrupted through the API.
- The service persists pending inputs, including bytes or text, on the PVC.
  Protect the claim and backups. Completed jobs drop the input and retain
  results for about 15 minutes, up to 256 recent results. The Redis result
  cache is separate and longer-lived. A restart resumes unstarted work only
  under the same configuration. Already-dispatched jobs with unknown outcome
  return `interrupted`. Running work can finish during graceful shutdown.
  Use one writer of the job directory. Do not scale this Deployment horizontally.
- For image descriptions, Redis remembers provider input rejections (HTTP
  400, 413, 415 and 422), refusals and incomplete captions for 24 hours.
  The cache stores only a reason code
  under a key derived from the profile, effective request settings and
  image bytes or URL. A hit avoids another paid attempt and returns the
  failure to the caller. Credentials, rate limits, network failures and
  server errors never populate this cache. Expiry alone does not restart
  a reader job that already ended.

## Upgrade an existing Obsidian installation

The two releases have independent lifecycles. The default service address in
the reader chart is `http://media-service:8080`. The reader queues background
work. The planner requests interactive work before approval. It retains the
fresh download, MIME, address pin and route checks for remote writes.
The reader and planner receive no provider keys. Reader Redis continues
to hold comments and change journals. A service outage leaves text search available and produces
review warnings. A failed mandatory remote download still rejects the edit.

For the first upgrade, back up the reader cache and wait for existing paid
jobs to settle. With an existing Docker Desktop installation, run these
commands from the root in Git Bash. Review the dry-run count before copying.

```bash
python tools/deploy.py --secrets-only
python tools/deploy_media.py
python tools/migrate_media_cache.py
python tools/migrate_media_cache.py --apply
python tools/deploy.py --only obsidian-mcp --no-forward
```

For a fresh install, create `media.values.local.yaml` in the repository root
(`{}` selects chart defaults) and run `python tools/deploy.py --no-forward`.
It syncs all documents from `secrets.yaml` once before deploying the configured
charts. The media chart receives derived profiles first, followed by the media
overrides. To deploy only media with existing Secrets use `python tools/deploy_media.py`.
To deploy only Obsidian use `python tools/deploy.py --only obsidian-mcp --no-forward`.
Reindex the reader to apply
new captions to already indexed notes. For an external release, specify
`mediaService.endpoint` and the matching `mediaProfile` on each vault.

By default the helper derives each public profile ID from the vault alias,
exports the alias privately as `cacheNamespace` to preserve existing keys,
and exports provider settings and Secret names from `values.local.yaml`.
Set `mediaProfile` explicitly to choose a stable public identifier. No host
paths, download allowlists, task rules, note contents or credentials are
exported. `media.values.local.yaml` merges last and can add independent
profiles. Keep provider settings aligned with client capabilities. A
moderation fingerprint mismatch triggers manual review. Use `--standalone`
only when the file defines every profile needed by all consumers.

Migration copies completed provider records and expiring legacy daily counters
only. It preserves absolute expiry, skips leases and comments, and never
overwrites existing keys. Run again safely for additional missing keys.
The scan is not a snapshot. New global and profile accounting starts empty,
and cache misses during cutover can incur charges. The original PVC remains
untouched. Do not delete it, as it may contain comments. Keep the new
`media-service-data` claim separate from all other data. Helm retains it
on uninstall. Configure `existingClaim` to reuse a dedicated volume.
