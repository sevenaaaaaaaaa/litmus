"""OpenFlow Platform v3 ForwardAuth + AI Proxy 双向协议测试（ConFlow Engine）."""

from __future__ import annotations

import json
import sys
import threading
import unittest
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
if str(ROOT) not in sys.path:
    sys.path.insert(0, str(ROOT))

from engine import llm, openflow_sdk  # noqa: E402


class TestConFlowOpenFlowProtocol(unittest.TestCase):
    def test_forward_auth_verify_and_tamper_reject(self) -> None:
        hdrs = openflow_sdk.sign_actor_headers(
            "admin", "admin:1", "admin", "cf_bridge_sec_01", email="ops@example.com", tenant="acme"
        )
        actor = openflow_sdk.verify_forward_auth_from_env(hdrs, {"OPENFLOW_BRIDGE_SECRET": "cf_bridge_sec_01"})
        self.assertIsNotNone(actor)
        assert actor is not None
        self.assertTrue(actor.is_admin)
        self.assertEqual(actor.tenant, "acme")

        bad = dict(hdrs)
        bad["X-OpenFlow-Actor-Id"] = "admin:999"
        self.assertIsNone(
            openflow_sdk.verify_forward_auth_from_env(bad, {"OPENFLOW_BRIDGE_SECRET": "cf_bridge_sec_01"})
        )

    def test_llm_chat_routes_through_openflow_ai_proxy(self) -> None:
        captured: list[dict] = []

        class MockProxy(BaseHTTPRequestHandler):
            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                raw = self.rfile.read(length).decode("utf-8")
                captured.append({
                    "path": self.path,
                    "auth": self.headers.get("Authorization"),
                    "plugin": self.headers.get("X-OpenFlow-Plugin-Id"),
                    "tenant": self.headers.get("X-OpenFlow-Tenant"),
                    "body": json.loads(raw),
                })
                resp = json.dumps({
                    "id": "chatcmpl-cf",
                    "object": "chat.completion",
                    "choices": [{"index": 0, "message": {"role": "assistant", "content": "ConFlow AI Proxy OK"}}],
                    "usage": {"prompt_tokens": 8, "completion_tokens": 6, "total_tokens": 14},
                }).encode("utf-8")
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(resp)))
                self.end_headers()
                self.wfile.write(resp)

            def log_message(self, format, *args):
                return

        srv = HTTPServer(("127.0.0.1", 0), MockProxy)
        port = srv.server_address[1]
        t = threading.Thread(target=srv.serve_forever, daemon=True)
        t.start()
        try:
            env = {
                "OPENFLOW_AI_PROXY_URL": f"http://127.0.0.1:{port}/api/ai-proxy.php",
                "OPENFLOW_BRIDGE_SECRET": "cf_ai_tok_55",
                "OPENFLOW_TENANT": "acme",
            }
            with mock.patch.dict("os.environ", env, clear=False):
                llm.set_provider(lambda: {"model": "gpt-4o-mini"})
                try:
                    self.assertTrue(llm.available())
                    self.assertTrue(llm.info()["via_openflow_proxy"])
                    out = llm.chat([{"role": "user", "content": "生成分镜大纲"}])
                    self.assertEqual(out, "ConFlow AI Proxy OK")
                    self.assertEqual(captured[0]["path"], "/api/ai-proxy.php")
                    self.assertEqual(captured[0]["auth"], "Bearer cf_ai_tok_55")
                    self.assertEqual(captured[0]["plugin"], "conflow-bridge")
                    self.assertEqual(captured[0]["tenant"], "acme")
                finally:
                    llm.set_provider(None)
        finally:
            srv.shutdown()
            srv.server_close()


if __name__ == "__main__":
    unittest.main()
