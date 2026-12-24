"""Disposable stdio MCP receiver. No vault, storage, provider key or file parser."""
import hashlib
import http.client
import ipaddress
import json
import os
import re
import secrets
import signal
import socket
import ssl
import sys
import time
from urllib.parse import urlsplit


LIMIT = 8 * 1024 * 1024
MAX_URL = 16384
HOST = "files.oaiusercontent.com"
DNS_LABEL = re.compile(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?")
TOOL = {
    "name": "probe_file_transfer",
    "description": (
        "Temporary transfer test for one authorized synthetic file up to 8 MiB. "
        "Only on explicit request, supply exactly one of presigned_url or file. "
        "For an existing Library image, prefer a fresh presigned_url from Library "
        "prepare_materialize if available. Pass it directly without a local copy. "
        "Never invent or print URLs or file IDs. Returns the byte count and SHA-256 "
        "and discards the bytes. No vault access or file creation."
    ),
    "inputSchema": {
        "type": "object", "additionalProperties": False, "minProperties": 1, "maxProperties": 1,
        "properties": {
            "presigned_url": {
                "type": "string", "minLength": 1, "maxLength": MAX_URL,
                "description": (
                    "Temporary signed HTTPS download URL from ChatGPT Library. "
                    "Pass unchanged as the sole argument. Treat as a secret. "
                    "Never pass a local path, data URL, ID or public share link."
                ),
            },
            "file": {
                "type": "object", "additionalProperties": False,
                "description": "Native file input for a local file. Omit when using presigned_url.",
                "properties": {k: {"type": "string"} for k in
                               ("download_url", "file_id", "mime_type", "file_name")},
                "required": ["download_url", "file_id"],
            },
        },
    },
    "annotations": {"readOnlyHint": True, "destructiveHint": False, "openWorldHint": False},
    "_meta": {"openai/fileParams": ["file"]},
}


class Refused(Exception):
    """Only constant diagnostic codes are safe to return."""


class UnknownHost(Refused):
    def __init__(self, host):
        super().__init__("unsupported_download_host")
        # Never echo a raw authority, tenant-supplied label or signed query.
        self.hint = "other"
        if re.fullmatch(r"oai[a-z0-9]{1,21}\.blob\.core\.windows\.net", host):
            self.hint = host
        elif re.fullmatch(r"[a-z][a-z-]{0,25}\.(?:oaiusercontent|openai|chatgpt)\.com", host):
            self.hint = host
        else:
            for suffix in ("blob.core.windows.net", "oaiusercontent.com", "openai.com",
                           "chatgpt.com", "oaistatic.com", "googleapis.com", "amazonaws.com"):
                if host == suffix or host.endswith("." + suffix):
                    self.hint = suffix if host == suffix else "*." + suffix
                    break


def is_file_host(host):
    # ChatGPT uses dynamic subdomains. Match a complete DNS suffix and
    # validate each label before consulting DNS or using it for TLS.
    if host == "files.openai.com":
        return True
    return (len(host) <= 253 and host.endswith(".oaiusercontent.com")
            and all(DNS_LABEL.fullmatch(label) for label in host.split(".")))


def target(file):
    fields = TOOL["inputSchema"]["properties"]["file"]["properties"]
    if (not isinstance(file, dict) or file.keys() - fields.keys()
            or not all(isinstance(v, str) for v in file.values())
            or not file.get("file_id", "").strip() or not file.get("download_url")):
        raise Refused("invalid_file_argument")
    return signed_target(file["download_url"])


def signed_target(url):
    # Preserve the exact escaped request target, including query order and
    # duplicate keys. Only the file host can authenticate the signature.
    if (not isinstance(url, str) or not url or len(url) > MAX_URL
            or not url.isascii() or not url.isprintable()
            or any(c in url for c in (" ", "#", "\\"))):
        raise Refused("invalid_url")
    try:
        parsed = urlsplit(url)
    except ValueError:
        raise Refused("invalid_url") from None
    if parsed.scheme != "https":
        raise Refused("expected_https")
    host = parsed.hostname or ""
    if not host or parsed.netloc.lower() not in (host, host + ":443"):
        raise Refused("invalid_authority")
    if not is_file_host(host):
        raise UnknownHost(host)
    if not parsed.path.startswith("/") or parsed.path.startswith("//") or not parsed.query:
        raise Refused("expected_signed_url")
    return host, parsed.path + "?" + parsed.query


def receive(response):
    if response.status != 200:
        raise Refused("redirect_refused" if 300 <= response.status < 400 else "download_rejected")
    if response.getheader("Content-Encoding", "identity").lower() != "identity":
        raise Refused("unexpected_encoding")
    length = response.getheader("Content-Length")
    if length is not None:
        if not length.isdigit() or response.getheader("Transfer-Encoding") is not None:
            raise Refused("invalid_length")
        length = int(length)
        if length > LIMIT:
            raise Refused("too_large")
    digest = hashlib.sha256()
    size = 0
    while chunk := response.read(min(65536, LIMIT + 1 - size)):
        size += len(chunk)
        if size > LIMIT:
            raise Refused("too_large")
        digest.update(chunk)
    if length is not None and size != length:
        raise Refused("incomplete_download")
    if not size:
        raise Refused("empty_file")
    return {"bytes": size, "sha256": digest.hexdigest()}


def download(host, path):
    # Pin a public IPv4 address and authenticate the original TLS hostname.
    # Never follow a redirect or pass a proxy, Referer, cookies or auth.
    addresses = socket.getaddrinfo(host + ".", 443, socket.AF_INET, socket.SOCK_STREAM)
    ip = ipaddress.ip_address(addresses[0][4][0])
    if not ip.is_global or ip.is_multicast:
        raise Refused("unsafe_address")
    context = ssl.create_default_context()
    with socket.create_connection((str(ip), 443), timeout=8) as raw:
        with context.wrap_socket(raw, server_hostname=host) as tls:
            conn = http.client.HTTPSConnection(host, timeout=8, context=context)
            conn.sock = tls
            try:
                conn.request("GET", path, headers={"Connection": "close"})
                with conn.getresponse() as response:
                    return receive(response)
            finally:
                conn.close()


def call(params):
    result = {"receipt": secrets.token_hex(12)}
    try:
        if time.time() >= int(os.environ.get("PROBE_EXPIRES_AT", "0")):
            raise Refused("probe_expired")
        args = params.get("arguments")
        if not isinstance(args, dict) or set(args) not in ({"file"}, {"presigned_url"}):
            raise Refused("expected_exactly_one_of_file_or_presigned_url")
        if "presigned_url" in args:
            result["source"] = "presigned_url"
            host, path = signed_target(args["presigned_url"])
        else:
            result["source"] = "file"
            host, path = target(args["file"])
        result.update(download(host, path))
    except UnknownHost as error:
        result.update(error=str(error), host_hint=error.hint)
    except Refused as error:
        result["error"] = str(error)
    except socket.gaierror:
        result["error"] = "dns_failed"
    except ssl.SSLError:
        result["error"] = "tls_failed"
    except TimeoutError:
        result["error"] = "download_timeout"
    except Exception:
        # Exceptions may contain the signed URL. Never log or forward them.
        result["error"] = "download_failed"
    return {"content": [{"type": "text", "text": json.dumps(result)}],
            "structuredContent": result, "isError": "error" in result}


def timeout(*_):
    raise TimeoutError()


def dispatch(message):
    method = message.get("method")
    params = message.get("params", {})
    if method == "initialize":
        return {"protocolVersion": params.get("protocolVersion", "2025-11-25"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "file-transfer-probe", "version": "0.1.0"}}
    if method == "tools/list":
        return {"tools": [TOOL]}
    if method == "ping":
        return {}
    if method == "tools/call" and params.get("name") == TOOL["name"]:
        signal.alarm(20)
        try:
            return call(params)
        finally:
            signal.alarm(0)
    return None


def main():
    signal.signal(signal.SIGALRM, timeout)
    while line := sys.stdin.buffer.readline(32769):
        if len(line) > 32768:
            return
        try:
            request = json.loads(line)
            if not isinstance(request, dict) or "id" not in request:
                continue
            result = dispatch(request)
            reply = {"jsonrpc": "2.0", "id": request["id"]}
            if result is None:
                reply["error"] = {"code": -32601, "message": "Unknown method or tool"}
            else:
                reply["result"] = result
            print(json.dumps(reply))
        except Exception:
            return


if __name__ == "__main__":
    main()
