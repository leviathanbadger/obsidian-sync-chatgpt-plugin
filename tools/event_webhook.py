"""Outbound-only transport for the private ChatGPT event relay."""
import base64
import hashlib
import hmac
import http.client
import ipaddress
import json
import re
import secrets
import socket
import ssl
import time
from urllib.parse import urlsplit


class CallbackError(Exception):
    """Only fixed reason codes may cross the RPC or diagnostic boundary."""


def callback(url):
    if (not isinstance(url, str) or len(url) > 4096 or not url.isascii()
            or re.search(r"[\x00-\x20\x7f\\#]", url)):
        raise CallbackError("invalid_url")
    try:
        parsed = urlsplit(url)
    except ValueError:
        raise CallbackError("invalid_url") from None
    # Restrict the private relay to ChatGPT/OpenAI, default HTTPS only.
    if parsed.scheme != "https" or not re.fullmatch(
        r"(?:[a-z0-9-]+\.)*(?:chatgpt\.com|openai\.com)(?::443)?", parsed.netloc.lower()
    ):
        raise CallbackError("invalid_url")
    return parsed


def signing_key(secret):
    if isinstance(secret, str) and secret.startswith("whsec_") and len(secret) <= 96:
        try:
            key = base64.b64decode(secret[6:], validate=True)
            if 24 <= len(key) <= 64:
                return key
        except ValueError:
            pass
    raise ValueError("Invalid signing key")


class PublicHTTPS(http.client.HTTPSConnection):
    def connect(self):
        # Pin the address we checked. TLS still verifies the callback hostname.
        for family, kind, proto, _, address in socket.getaddrinfo(
            self.host, 443, type=socket.SOCK_STREAM
        ):
            ip = ipaddress.ip_address(address[0])
            if (not ip.is_global or ip.is_multicast or ip.is_reserved
                    or getattr(ip, "ipv4_mapped", None) is not None):
                raise CallbackError("invalid_url")
            sock = socket.socket(family, kind, proto)
            try:
                sock.settimeout(self.timeout)
                sock.connect(address)
                self.sock = self._context.wrap_socket(sock, server_hostname=self.host)
                return
            except Exception:
                sock.close()
                raise
        raise CallbackError("connection_failed")


def post(subscription, message):
    parsed = callback(subscription["url"])
    path = (parsed.path or "/") + ("?" + parsed.query if parsed.query else "")
    body = json.dumps(message, separators=(",", ":")).encode()
    stamp = str(int(time.time()))
    # Verification uses a separate webhook ID, never an extra field in the body.
    identifier = message.get("eventId") or "verify_" + secrets.token_hex(16)
    signed = f"{identifier}.{stamp}.".encode() + body
    keys = [subscription["secret"]]
    if subscription.get("rotation_until", 0) > time.time():
        keys.append(subscription["previous_secret"])
    signatures = [base64.b64encode(hmac.digest(signing_key(key), signed, hashlib.sha256)).decode()
                  for key in keys]
    headers = {
        "Content-Type": "application/json",
        "webhook-id": identifier,
        "webhook-timestamp": stamp,
        "webhook-signature": " ".join("v1," + value for value in signatures),
        "X-MCP-Subscription-Id": subscription["id"],
    }
    connection = PublicHTTPS(parsed.hostname, timeout=6, context=ssl.create_default_context())
    try:
        connection.request("POST", path, body, headers)
        response = connection.getresponse()
        if not 200 <= response.status < 300:
            # No redirects, no response body in logs, and no retry of permanent errors.
            raise CallbackError(f"http_{response.status}")
        if "challenge" in message:
            raw = response.read(4097)
            if len(raw) > 4096:
                raise CallbackError("challenge_failed")
            try:
                echo = json.loads(raw).get("challenge")
                if isinstance(echo, str) and hmac.compare_digest(echo, message["challenge"]):
                    return
            except (ValueError, TypeError, AttributeError, RecursionError):
                pass
            raise CallbackError("challenge_failed")
    except TimeoutError:
        raise CallbackError("timeout") from None
    except (OSError, http.client.HTTPException):
        raise CallbackError("connection_failed") from None
    finally:
        connection.close()
