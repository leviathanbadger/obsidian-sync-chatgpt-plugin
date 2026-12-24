# Reliability and safety review, 2026-12-24

Scope starts at `0e1c6dd`. Changes are local. The checks use synthetic
notes and isolated services. No real Sync publication, paid provider call,
desktop plugin installation, or production tunnel reload is part of this review.

## Findings and regression coverage

| Area | Failure and correction | Regression coverage |
| --- | --- | --- |
| Writer | If staging a later proposal failed, earlier files could be waiting for proof of an upload that never started. Restore known bytes before upload and retain the recovery gate for unfamiliar bytes. | Writer journal tests, isolated two-note Headless fixture and Helm writer test |
| Permissions and review | Helm and Rust rejected exact image exclusions. An approval rule for an additional note could be obscured by an automatic rule. Allow image names only as exclusions and show the relevant manual rule. | Vault policy tests, Helm writer fixture and desktop approval tests |
| Media submissions | A lost reply could trigger another paid submission. Retry interrupted polling with the issued ticket. Stop after an ambiguous submission and reject inconsistent job IDs or results. | Loopback HTTP disconnect tests in `media-client` |
| Image work | Rejected or incomplete results could be retried indefinitely. Cache refusals, allow two additional attempts for transient provider faults, and distinguish cache outages before and after dispatch. | Image, search and Redis rejection tests |
| Video work | Metadata loss could reset retry counters or discard completed analysis. Keep existing work hidden until eligible. Credential probes no longer signal a false recovery. Clone only one provider batch at a time. | Video watcher tests and the seeded YouTube and Gemini fixture |
| Media service | Crash recovery depended on directory order and extended ticket lifetime. Prefer the most advanced durable state, sync directory updates and preserve expiry. Check both processing workers in health probes. | Queue recovery and worker exit tests |
| Comments and history | A stale reconciliation could repeatedly lose a Redis comparison. Reload the winning snapshot. Wait for Redis during cold starts before serving requests, with a single bounded delay budget across vaults. | Watcher tests, disposable Redis, delayed socket and Headless restart fixtures |
| Events | Callback verification held a database lock. Late callbacks could revoke a renewed subscription. Bad journal pages could stall other deliveries or repeat changes. Compare subscription identity and checkpoint before committing. | Event suite with local webhook doubles and a real containerized reader |
| Desktop | Malformed pagination could grow without bound. Reject missing entries and stop after 512 pages or 32 MiB per traversal. Cancel obsolete requests when disconnecting. | Plugin build and reader tests |
| Headless | Interrupted atomic writes left hidden partial exports. Clean up only recognized staging files in worker-owned export directories. | Node export suite on Windows and Linux |
| Deployment | Concurrent edits and image builds could change the values or image between checks and upgrade. Reuse the exact values bytes and Docker build ID. | Deployment tests, Helm rendering and synthetic monitoring upgrade |

## Verification results

The standard Rust suite passed 404 tests. The four Redis-dependent cases and
the release-mode benchmark also passed separately. Rust formatting and Clippy
with warnings denied passed. The desktop plugin passed 31 tests, the event
suite passed 71, and all 11 export tests ran successfully on Linux.

The first video run detected a reader restart. Its original exit reason
was unavailable after fixture cleanup. A separate test now withholds the
Redis socket during reader startup and verifies recovery without a container
restart policy. That test passed, and the full video rerun including both
credential rotations completed with zero restarts and zero provider attempts.

## Reproducing the review

Use the Rust workspace commands from the README. Run `python -B tests/redis_cache.py`
separately for the Redis-dependent Rust cases. The remaining ignored case
is the offline benchmark, available with
`cargo test --release --locked -p obsidian-edits synthetic_edits -- --ignored`.

The following checks cover the relay, deployment tooling and plugin.

```bash
python -B tests/deploy_secrets.py
python -B tests/windows_tunnel.py
python -B tests/headless_login.py
python -B tests/test_note_events.py --docker
node --test tests/headless-export.test.mjs
(cd obsidian-plugin && npm run build && npm test)
```

The export suite includes a Linux-only directory test. Run it on Linux
for full coverage. The following integration tests require Docker Desktop
with its local Kubernetes cluster. They create temporary resources. Leave
the image test's paid mode disabled.

```bash
docker build -t obsidian-mcp:comment-qa .
docker build --target media -t media-service:comment-qa .
python -B tests/comment_api.py
python -B tests/helm_sidecars.py
python -B tests/helm_writer.py
python -B tests/helm_monitoring.py
python -B tests/image_analysis.py
python -B tests/video_metadata.py
```

## Limits and operator decisions

No confirmed fix is awaiting an operator decision. Existing limits remain relevant.

- The provider may have accepted a request whose response was lost. The reader
  stops the affected job. A fresh index, a new request or cache expiry can still
  cause another attempt. Exactly-once billing across restarts would need
  durable request identity and support from the provider.
- Once an upload might have started, automatic rollback could undo changes on
  another device. Preserve backups and follow [writer recovery](writer-recovery.md)
  for genuinely uncertain outcomes. Sync delivers files individually.
- The internal media service still assumes trusted cluster clients. Existing
  budgets limit spending. Access control for that service remains a separate
  deployment decision.
- The checks exercise specific failure paths. They do not prove absence of
  races or leaks under sustained load. Live provider behavior, interactive
  desktop rendering and ChatGPT discovery were outside the synthetic run.
