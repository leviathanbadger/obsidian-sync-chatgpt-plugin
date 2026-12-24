"""Synthetic-only tests. No network or vault access."""
import hashlib
import io
import json
import os
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
from file_probe import probe
import gateway_schema


class Response(io.BytesIO):
    def __init__(self, data, status=200, **headers):
        super().__init__(data)
        self.status = status
        self.getheader = headers.get


FILE = {"file_id": "file_example", "download_url": "https://files.oaiusercontent.com/a?sig=private"}


@patch.dict(os.environ, PROBE_EXPIRES_AT="4102444800")
class Transfer(unittest.TestCase):
    def test_native_schema(self):
        self.assertEqual(probe.TOOL["name"], gateway_schema.FILE_TOOL)
        self.assertEqual(probe.TOOL["_meta"]["openai/fileParams"], ["file"])
        prop = probe.TOOL["inputSchema"]["properties"]["file"]
        self.assertEqual(set(prop["properties"]), set(FILE) | {"mime_type", "file_name"})
        self.assertEqual(set(prop["required"]), set(FILE))
        schema = probe.TOOL["inputSchema"]
        self.assertFalse(schema.get("required"))
        self.assertEqual((schema["minProperties"], schema["maxProperties"]), (1, 1))
        self.assertEqual(schema["properties"]["presigned_url"]["type"], "string")

    def test_presigned_url_is_used_verbatim_and_never_returned(self):
        path = "/x%2By?key=a+b&key=%20&sig=private%2F%3D"
        args = {"presigned_url": "https://a7.files.oaiusercontent.com" + path}
        body = gateway_schema.TEST_FILE
        with patch.object(probe, "download", return_value=probe.receive(Response(body))) as get:
            reply = probe.call({"arguments": args})
            get.assert_called_once_with("a7.files.oaiusercontent.com", path)
        self.assertNotIn("private", json.dumps(reply))
        self.assertFalse(reply["isError"])
        data = reply["structuredContent"]
        self.assertEqual(data["source"], "presigned_url")
        self.assertEqual(data["bytes"], len(body))
        self.assertEqual(data["sha256"], hashlib.sha256(body).hexdigest())
        with patch.object(probe, "download", side_effect=OSError(path)):
            reply = probe.call({"arguments": args})
        self.assertTrue(reply["isError"])
        self.assertNotIn("private", json.dumps(reply))

    def test_presigned_url_rejects_mixed_invalid_and_expired_requests_before_dns(self):
        url = FILE["download_url"]
        with patch("socket.getaddrinfo") as dns:
            for args in [{"file": FILE, "presigned_url": url}, {"presigned_url": url, "file_id": "test"},
                         *({"presigned_url": value} for value in
                           (None, 2, {}, FILE, "", url + "x" * probe.MAX_URL, "data:image/png;base64,AA=="))]:
                reply = probe.call({"arguments": args})
                self.assertTrue(reply["isError"])
                self.assertNotIn("private", json.dumps(reply))
            with patch.dict(os.environ, PROBE_EXPIRES_AT="0"):
                reply = probe.call({"arguments": {"presigned_url": url}})
                self.assertEqual(reply["structuredContent"]["error"], "probe_expired")
            dns.assert_not_called()

    def test_receives_only_bytes(self):
        data = gateway_schema.TEST_FILE
        with patch.object(probe, "download", side_effect=lambda host, path: probe.receive(Response(data))) as get:
            reply = probe.call({"arguments": {"file": dict(FILE, file_name="../private", mime_type="ignored")}})
            get.assert_called_once_with(probe.HOST, "/a?sig=private")
        self.assertNotIn("private", json.dumps(reply))
        self.assertNotIn("file_example", json.dumps(reply))
        self.assertFalse(reply["isError"])
        self.assertEqual(reply["structuredContent"]["source"], "file")
        self.assertEqual(reply["structuredContent"]["bytes"], len(data))
        self.assertEqual(reply["structuredContent"]["sha256"], hashlib.sha256(data).hexdigest())

    def test_download_limit_and_integrity(self):
        data = bytes(range(256)) * 32768
        self.assertEqual(probe.receive(Response(data))["sha256"], hashlib.sha256(data).hexdigest())
        for response in (Response(data+b"x"), Response(b""), Response(b"x", 302), Response(b"x", 206),
                         Response(b"x", **{"Content-Length": "2"}),
                         Response(b"x", **{"Content-Length": "8388609"}),
                         Response(b"x", **{"Content-Encoding": "gzip"})):
            with self.assertRaises(probe.Refused):
                probe.receive(response)

    def test_native_hosts_and_authority(self):
        for authority, expected in [("FILES.OAIUSERCONTENT.COM:443",probe.HOST),
                                    ("files-us.oaiusercontent.com","files-us.oaiusercontent.com"),
                                    ("files.openai.com","files.openai.com"),
                                    ("a7-89.oaiusercontent.com","a7-89.oaiusercontent.com"),
                                    ("a7.files.oaiusercontent.com","a7.files.oaiusercontent.com")]:
            file = dict(FILE, download_url=f"https://{authority}/a?sig=private")
            self.assertEqual(probe.target(file), (expected, "/a?sig=private"))

    def test_rejected_hosts_are_classified_without_echoing_credentials(self):
        for authority, hint in [("chatgpt.com", "chatgpt.com"), ("oaitest.blob.core.windows.net", "oaitest.blob.core.windows.net"),
                                ("private123.blob.core.windows.net","*.blob.core.windows.net"),
                                ("private123.openai.com", "*.openai.com"), ("private.example", "other"),
                                ("files.oaiusercontent.com.private.example", "other")]:
            file = dict(FILE, download_url=f"https://{authority}/private?sig=private")
            with patch("socket.getaddrinfo") as dns:
                reply = probe.call({"arguments": {"file": file}})
                dns.assert_not_called()
            self.assertEqual(reply["structuredContent"]["error"], "unsupported_download_host")
            self.assertEqual(reply["structuredContent"]["host_hint"], hint)
            self.assertNotIn("private", json.dumps(reply))

    def test_invalid_labels_and_bare_domain_never_reach_dns(self):
        for prefix in ("", ".", "bad..", "-bad.", "bad-.", "bad%.", "bad_.",
                       "a" * 64 + ".", ("a" * 60 + ".") * 4):
            file = dict(FILE, download_url=f"https://{prefix}oaiusercontent.com/a?sig=private")
            with patch("socket.getaddrinfo") as dns:
                reply = probe.call({"arguments": {"file": file}})
            dns.assert_not_called()
            self.assertTrue(reply["isError"])

    def test_dynamic_file_host_checks_public_address_before_connecting(self):
        file = dict(FILE, download_url="https://a7.files.oaiusercontent.com/a?sig=private")
        with patch("socket.getaddrinfo", return_value=[(0, 0, 0, 0, ("127.0.0.1", 443))]) as dns, \
                patch("socket.create_connection") as connect:
            reply = probe.call({"arguments": {"file": file}})
        self.assertEqual(dns.call_args.args[0], "a7.files.oaiusercontent.com.")
        self.assertEqual(reply["structuredContent"]["error"], "unsafe_address")
        connect.assert_not_called()

    def test_no_arbitrary_urls(self):
        for url in ["https://files.openai.com@files.oaiusercontent.com/a?b",
                    "https://files.oaiusercontent.com:/a?b", "https://otheroaiusercontent.com/a?b",
                    "https://files-us.oaiusercontent.com.evil.example/a?b", "file:///etc/passwd", "https://127.0.0.1/a?b", "https://evil.example/a?b",
                    "https://files.oaiusercontent.com.evil.example/a?b", "https://files.oaiusercontent.com@evil.example/a?b",
                    "http://files.oaiusercontent.com/a?b", "https://files.oaiusercontent.com:444/a?b",
                    "https://files.oaiusercontent.com/a", FILE["download_url"]+"\n", FILE["download_url"]+"#x"]:
            with self.assertRaises(probe.Refused):
                probe.target(dict(FILE, download_url=url))
            with self.assertRaises(probe.Refused):
                probe.signed_target(url)
        with patch("socket.getaddrinfo", return_value=[(0,0,0,0,("169.254.169.254",443))]), \
                patch("socket.create_connection") as connect, self.assertRaises(probe.Refused):
            probe.download(probe.HOST, "/a?b")
        connect.assert_not_called()

    def test_expiry_and_invalid_inputs_never_fetch(self):
        with patch.object(probe, "download") as get:
            for args in [{}, {"file": "not a reference"}, {"file": dict(FILE, file_id="")}, {"file": FILE, "path":"x"}]:
                self.assertTrue(probe.call({"arguments": args})["isError"])
            with patch.dict(os.environ, PROBE_EXPIRES_AT="0"):
                self.assertEqual(probe.call({"arguments":{"file":FILE}})["structuredContent"]["error"], "probe_expired")
            get.assert_not_called()

    def test_exception_does_not_echo_secret(self):
        with patch.object(probe, "download", side_effect=OSError("private")):
            reply = probe.call({"arguments":{"file":FILE}})
        self.assertTrue(reply["isError"])
        self.assertNotIn("private", json.dumps(reply))


if __name__ == "__main__":
    unittest.main()
