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
`matched synthetic file`. The local diagnostic stores only the last timestamp,
input mode and comparison result and clears on relay attachment. Do not share the file
reference or temporary download URL.

If ChatGPT cannot select the generated file, try downloading the test file
and attaching it to a new message. This separates selection failures from
download failures. A missing tool or missing native input metadata points
to a discovery problem. `unsupported_download_host` means that the probe
refused the URL before fetching. Share only the `host_hint` and error
code if that happens. `download_rejected` means the allowed
server returned a non-success response. `probe_expired` requires a new build.

## Test an existing Library image with a presigned URL

This route tests an existing synthetic image without generating a new one,
making a local copy or handing its library ID to the probe. Use a chat with
access to the original and permission to materialize it. Try this prompt.

> Use the existing synthetic image's Library ID and `prepare_materialize` to
> obtain a fresh presigned HTTPS download URL. If unavailable, stop and say so.
> Call `probe_file_transfer` once with only `presigned_url` set to that exact
> URL. Do not use `file`, download the image locally or re-upload it. Never
> print the URL or ID. Report only the source, byte count and SHA-256, or the
> error code and sanitized host hint.

Only `file` is registered in `openai/fileParams`. `presigned_url` is a plain
string. Pass exactly one argument, omitting the other entirely. The probe
uses the same download restrictions for both routes. Use the signed link
immediately and keep it out of messages, command lines, logs and bug reports.
If the link expires, request a new one. The probe does not refresh it.

Check `python -B tools/tunnel_service.py status` for `presigned_url` in the
discovery receipt and the new transfer result. Compare the result with the
original digest when available. A transfer alone does not establish that
the Library returned the exact requested version.

## Test generated images

Both a Python-generated PNG and a native ChatGPT image passed the Windows
test with matching SHA-256 digests. The native test required the generating
agent to retain the image bytes and create a local file for upload. It
worked without a saved path from the generator or access from Python.

### Native image handoff

1. Generate a small synthetic image in the original conversation. In the same
   JavaScript call, retain the generation result with `store()` or an equivalent
   in-memory mechanism. Display the image normally. Never print the raw result.
2. If `output_hint` identifies an accessible original file, use that file.
   In the successful test there was no hint. The agent instead extracted the
   Base64 payload from the `image_url` data URL and decoded it directly into
   the original bytes. Do not render, resize or re-encode the image.
3. Write those bytes to a fresh temporary file in the uploading client's
   workspace. Use a short filename with the correct extension. When the Node
   REPL failed to start, the agent ran a local Node.js process and streamed
   the payload over standard input with echo disabled. Keep the payload out
   of command-line arguments, logs and chat text.
4. Pass the file's **absolute local path** to `probe_file_transfer` through
   the client's native file input. Compare the byte count and SHA-256 of
   the original bytes with the response. Remove only the temporary copy
   created for the test once the call finishes.

### Verify and troubleshoot

Test a Python-created PNG and a native image-generation artifact separately.
For each, compare the original byte count and SHA-256 with the tool response.
The local relay reports `other bytes` for any successful image transfer,
because its only known digest belongs to the text fixture above. It retains
only the latest result. Check the timestamp after each call.

If the client reports `failed to upload` with Windows `os error 206` and
there is no new receipt, the client failed while preparing the file input.
The receiver has no download host to inspect at that point. Do not include
the rejected input in a bug report. It could contain the entire image.

If Python has access to the original file, try `shutil.copyfile` to a fresh,
short filename with the same extension in the chat workspace. Pass the copy
as a native file, using the same method as the Python PNG. Compare all three
digests (original, copy and received bytes). Avoid image decoding or
re-encoding, and never supply a data URL or base64 as a filename. If Python
cannot access the original, report that limitation separately. Downloading
and reattaching the image tests a different workflow.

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
