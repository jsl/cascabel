"""Port selection, bind verification and manifest normalization, without sockets or builds."""
import contextlib
import io
import unittest

import production as p


def plan_manifest(bind):
    values = {"schema": p.PLAN_SCHEMA, "transport": "plain_tcp", "bind_addr": bind,
              "trusted_proxy_cidrs": "0", "trusted_proxy_loopback": "false",
              "livez_path": "/livez", "readyz_path": "/readyz",
              "require_deps_healthy": "false", "fail_closed_on_drain": "true",
              "restart_max_restarts": "3", "restart_window_ms": "5000", "drain_grace_ms": "2000"}
    lines = [f"{key}={values.get(key, '16')}" for key in p.PLAN_KEYS]
    return lines + [f"body_limit={p.BODY_LIMIT}",
                    "41 account=1 owner=1 approve=owner view=owner+manager job=delegated",
                    "| GET | `/readyz` | public |", ""]


class PortSelection(unittest.TestCase):
    def test_default_and_range(self):
        with contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(p.arguments([]).port, 39264)
            for port in (39200, 39264, 39299):
                self.assertEqual(p.arguments(["--port", str(port)]).port, port)
            for port in (39199, 39300):
                with self.subTest(port=port), self.assertRaises(SystemExit):
                    p.arguments(["--port", str(port)])

    def test_port_reaches_manifest_and_worker_environment(self):
        self.assertEqual(p.environment()[p.PORT_ENV], "39264")
        env = p.environment(39231)
        self.assertEqual(env[p.PORT_ENV], "39231")
        for name in ("SESSION_KEY", "FIXTURE_KEY", "LOGIN_1", "LOGIN_4"):
            self.assertEqual(len(env[name]), 64)
        with self.assertRaises(ValueError):
            p.environment(39300)


class BindNormalization(unittest.TestCase):
    def test_only_the_verified_port_is_normalized(self):
        normalized = []
        for port in (39200, 39264, 39299):
            with self.subTest(port=port):
                raw = plan_manifest(f"127.0.0.1:{port}")
                snapshot = list(raw)
                p.production_plan(raw, port)
                result = p.normalize(raw, port)
                self.assertEqual(raw, snapshot, "input manifest mutated")
                self.assertEqual(result[p.BIND_INDEX], p.NORMALIZED_BIND)
                differ = [i for i, (a, b) in enumerate(zip(raw, result)) if a != b]
                self.assertEqual(differ, [p.BIND_INDEX])
                self.assertEqual(len(result), len(raw))
                normalized.append(result)
        # One reviewed inventory covers the whole range.
        self.assertTrue(all(n == normalized[0] for n in normalized))

    def test_normalization_does_not_hide_other_drift(self):
        reviewed = p.normalize(plan_manifest("127.0.0.1:39264"), 39264)
        changed = plan_manifest("127.0.0.1:39231")
        changed[p.PLAN_KEYS.index("max_connections")] = "max_connections=17"
        self.assertNotEqual(p.normalize(changed, 39231), reviewed)

    def test_bind_mismatch_is_rejected(self):
        cases = {
            "other port": ("127.0.0.1:39264", 39231),
            "default ignored request": ("127.0.0.1:39264", 39299),
            "wildcard host": ("0.0.0.0:39231", 39231),
            "ipv6 loopback": ("[::1]:39231", 39231),
            "outside range": ("127.0.0.1:39300", 39300),
        }
        for name, (bind, port) in cases.items():
            with self.subTest(name), self.assertRaises(ValueError):
                p.normalize(plan_manifest(bind), port)
        with self.assertRaisesRegex(ValueError, "supervised port"):
            p.production_plan(plan_manifest("127.0.0.1:39264"), 39231)

    def test_bind_line_must_be_unique_and_in_place(self):
        duplicate = plan_manifest("127.0.0.1:39231") + ["bind_addr=127.0.0.1:39231"]
        missing = [line for line in plan_manifest("127.0.0.1:39231")
                   if not line.startswith("bind_addr=")]
        for manifest in (duplicate, missing):
            with self.assertRaises(ValueError):
                p.normalize(manifest, 39231)


if __name__ == "__main__":
    unittest.main()
