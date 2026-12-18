# Dummy MCP service for ChatGPT web

## Goal

Prove that a chat on **chatgpt.com** can discover and call one harmless tool on the developer's machine through **OpenAI Secure MCP Tunnel**. A local Codex tool call alone only verifies the local service.

The developer reports seeing the relevant access options. End-to-end access is still unverified. Platform tunnel permissions, the tunnel's association with the target ChatGPT workspace, and permission to add a custom MCP server in ChatGPT are separate checks. Test the actual account before drawing conclusions from plan names.

## Starting point

- The development environment is VS Code with Codex on Windows and WSL 2. Docker Desktop is available. Its earlier Kubernetes startup problem was resolved by updating WSL.
- Keep this experiment independent of Kubernetes and Docker MCP Gateway. A dedicated dummy service avoids granting remote access to real tools. Docker packaging is optional. No language or framework has been selected. Follow the repo's existing conventions and the user's next request.
- Prefer the native outbound tunnel. Consider Cloudflare Tunnel with MCP-compatible OAuth only if requested and if ChatGPT accepts a custom HTTPS server URL. A public URL cannot grant missing ChatGPT permissions.

## Suggested first test

1. Use an MCP SDK to expose a single read-only tool such as `echo_probe(nonce)`. Return the short input and a fresh server-generated receipt ID. Log only that ID and a timestamp locally. For stdio, send logs to stderr and reserve stdout for MCP.
2. Test initialization, tool discovery and invocation locally, including invalid input. Prefer stdio for a simple local process. For an existing HTTP service, use Streamable HTTP at a private endpoint reachable from the tunnel client.
3. Use [Platform Tunnels](https://platform.openai.com/settings/organization/tunnels) to check the owning organization and target ChatGPT workspace. Use the official [tunnel-client](https://github.com/openai/tunnel-client/releases/latest) and its current `help quickstart`. Configure a dedicated profile with the service command or URL, run `doctor`, then keep `run` active during discovery and testing.
4. In [ChatGPT Plugins](https://chatgpt.com/plugins), choose **+ → Add custom MCP server → Connection → Tunnel**. Select the associated tunnel. Have the user handle sign-in, credential entry and any required approvals.
5. In a new web chat, invoke the tool with a fresh non-sensitive nonce. Match the returned receipt ID to the local log. Record which checks passed and any remaining blocker. A plausible echo without a matching server receipt is insufficient evidence.

Keep API keys out of chat, source control, command history and logs. Supply the runtime key privately through the environment or a secret store. Use placeholders in examples. Do not expose the Docker socket, kubeconfig, filesystem, shell, or a public listener for this test. Document how to stop the client and service.

[OpenAI Secure MCP Tunnel guide](https://developers.openai.com/api/docs/guides/secure-mcp-tunnels) · [Connecting a custom MCP server](https://developers.openai.com/api/docs/guides/custom-mcp-server)
