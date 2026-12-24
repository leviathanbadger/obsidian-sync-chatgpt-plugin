# Temporary native file transfer probe

This test covers ChatGPT, the Secure MCP Tunnel, Docker MCP Gateway and a
standalone stdio container. It uses the [native OpenAI file input contract](https://developers.openai.com/plugins/reference#file-apis).
Whether a chat can hand off its own generated artifact must be tested in
that chat. A successful upload of a user-selected file only proves upload support.

## Run in ChatGPT

Refresh the existing plugin and open a new chat with the plugin enabled.
Use a synthetic file only. Try this prompt.

> Use Python to create `probe.txt` with exactly the bytes `b"file-transfer-probe-v1\n"`.
> Call `probe_file_transfer` once with that generated file as a native file
> input. Do not invent a URL or file ID. Report only the byte count and
> SHA-256, or the error code.

The expected result is **23 bytes**, with a single LF at the end and SHA-256
`5a5affc742e590fc714145f9de4094934bd05e80ea6eb79d017de9001d3031df`.
Run `python -B tools/tunnel_service.py status` with the event relay enabled.
Look for a fresh discovery receipt with native file input and a subsequent
`matched synthetic file`. The local diagnostic stores only the last timestamp
and comparison result and clears on relay attachment. Do not share the file
reference or temporary download URL.

If ChatGPT cannot select the generated file, try downloading the test file
and attaching it to a new message. This separates selection failures from
download failures. A missing tool or missing native input metadata points
to a discovery problem. `unsupported_download_host` means that the probe
refused the URL before fetching. Share only the `host_hint` and error
code if that happens. `download_rejected` means the allowed
server returned a non-success response. `probe_expired` requires a new build.

## Deploy on Windows with Docker Desktop

Use Git Bash at the repository root. The existing tunnel profile, worker
and event relay must already be configured. Check that the profile and
catalog have no conflicting entry before registering the probe. No Helm
upgrade, vault mount, provider credential or extra listening port is needed.

```bash
python -B tests/test_file_transfer.py
python -B tests/test_note_events.py
docker build --network=none --build-arg EXPIRES_AT="$(( $(date +%s) + 86400 ))" \
  -t file-transfer-probe:local tools/file_probe
cp -n tools/file_probe/file-transfer-probe.yaml "$HOME/.docker/mcp/catalogs/"
docker mcp profile server add chatgpt-tunnel --server file://file-transfer-probe.yaml
mkdir -p target/tunnel-probe
touch target/tunnel-probe/file-probe.enabled
python -B tools/tunnel_service.py restart
python -B tools/tunnel_service.py status
```

The image denies requests by default and after the build's expiry.
Expiry does not remove cached tool listings. To remove the tool, run the
following commands, wait for readiness, and refresh the plugin again.

```bash
docker mcp profile server remove chatgpt-tunnel file-transfer-probe
rm -f target/tunnel-probe/file-probe.enabled
python -B tools/tunnel_service.py restart
```

The probe receives a file reference through the Gateway with call logging
disabled. It consumes at most 8 MiB plus one overflow byte, hashes the raw
bytes, and discards them. No filenames are interpreted, no content is
rendered, and nothing goes into a vault or analysis service. Only HTTPS
GETs to valid subdomains of `oaiusercontent.com` or to `files.openai.com`
on a pinned public IPv4 address are accepted. ChatGPT can use dynamically
named hosts in the [OpenAI file domain](https://help.openai.com/en/articles/9247338-network-recommendations-for-chatgpt-errors-on-web-and-apps).
The bare domain and lookalike suffixes are refused. Explicit
port 443 is permitted. TLS validates the selected hostname. Redirects, encoded responses and
arbitrary origins are refused. A URL query is required but only the file
host can verify a signature. Treat signed URLs as bearer credentials.
