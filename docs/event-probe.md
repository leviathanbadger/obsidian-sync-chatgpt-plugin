# Test a Dot wake-up through the Toolkit tunnel

This opt-in test implements [MCP Events](https://developers.openai.com/plugins/build/mcp-events)
at the tunnel's stdio boundary. The Docker Gateway doesn't advertise events
on its own. The relay adds `probe.task_changed` and `read_event_probe` and
forwards the usual tools to the Gateway. The standalone echo probe stays
separate. No change to the reader, Kubernetes or any vault is required.

Use only the private, single-operator [Windows tunnel](../README.md#secure-mcp-tunnel-with-docker-mcp-toolkit).
The probe treats that connection as one principal, allows one verified
subscription, and expires two hours after activation. The callback and signing
key are stored in a Windows user DPAPI-protected record under the ignored
`target/tunnel-probe/` directory. Run these commands as that same Windows user.
Only HTTPS on the default port at ChatGPT or OpenAI domains is accepted.
A fresh DNS lookup and address check precede each connection. Redirects
are refused. The probe cannot be used to send arbitrary content.

## Run one test

1. Start the probe and reload the tunnel. This briefly interrupts the
   connection. Allow time for the worker to reconnect.

   ```bash
   python -I -B tools/event_probe.py enable
   python -I -B tools/tunnel_service.py restart
   python -I -B tools/tunnel_service.py status
   ```

2. Once the replacement worker is ready, rescan the plugin in ChatGPT.
   Look for the event and the receipt tool. Ask your Dot:

   > Subscribe to probe.task_changed. When it arrives, use its nonce to
   > call read_event_probe and send me the returned receipt. Don't poll
   > or call any other tools.

3. Check for `subscribed: True` after the signed challenge succeeds.
   Let the Dot idle. Only the local operator can send the synthetic event.

   ```bash
   python -I -B tools/event_probe.py status
   python -I -B tools/event_probe.py fire
   python -I -B tools/event_probe.py status
   ```

4. `accepted` records a successful HTTP response. ChatGPT can batch events
   and process them later. A successful call with the unpredictable nonce
   sets `receipt read: True` and shows a synthetic receipt in local status.
   Compare that with the Dot's message. Do not paste the nonce into a chat.
   After a transient delivery failure, repeat `fire` after the backoff.
   There are at most three attempts with the same event ID. There is no replay.

5. Tell the Dot to stop monitoring the event. Check for `unsubscribed`,
   then disable the probe, reload the tunnel and refresh the plugin again.

   ```bash
   python -I -B tools/event_probe.py disable
   python -I -B tools/tunnel_service.py restart
   ```

## Troubleshooting

- `initialized` records the relay adding event support during MCP initialization.
  `events/list` records event discovery. Seeing only the receipt tool after a
  rescan can indicate that the upstream client did not forward event discovery.
- A rejected callback or failed challenge leaves a new subscription inactive.
  Check local status for the reason. Keep callback URLs and signing keys private.
- If disabled or expired, the probe rejects further calls. The next access
  clears expired state. A reload returns to the ordinary Gateway and a plugin
  refresh clears stale discovery. Changes to the probe itself do not affect
  the worker's reader-schema detector.
- Local tests use simulated callbacks and isolated storage. They cannot prove
  a cloud subscription or a wake-up. Run `python -I -B tests/event_probe.py`
  for offline coverage and `python -I -B tests/toolkit_gateway.py` to test
  both Gateway modes against Docker Desktop.
