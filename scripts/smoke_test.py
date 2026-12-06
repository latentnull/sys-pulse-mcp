#!/usr/bin/env python3
"""End-to-end smoke test for the sys-pulse MCP server over stdio JSON-RPC.

Starts the built binary with this repository as the only allowed base, performs the
MCP handshake, and checks that tools, resources, and structured errors behave as the
skill documents. Standard library only. Exit code 0 = pass.

Usage: python scripts/smoke_test.py [path/to/sys-pulse-mcp]
"""

from __future__ import annotations

import json
import os
import subprocess
import sys
import threading
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EXPECTED_TOOLS = {
    "system_overview",
    "disk_usage",
    "repo_status",
    "top_processes",
    "port_check",
    "gpu_telemetry",
    "workspace_pulse",
    "network_io",
    "disk_io",
    "sensors",
    "file_locks",
}
EXPECTED_RESOURCES = {
    "sys://telemetry/snapshot",
    "sys://telemetry/trends",
    "sys://config/allowed-bases",
}
TIMEOUT_SECS = 30


JSON_TYPES = {
    "object": dict,
    "array": list,
    "string": str,
    "boolean": bool,
    "null": type(None),
}


def schema_errors(schema: dict, value, path: str = "$") -> list[str]:
    """Minimal JSON Schema check: type, required, properties, items, additionalProperties."""
    errors: list[str] = []
    kinds = schema.get("type")
    if kinds is not None:
        kinds = kinds if isinstance(kinds, list) else [kinds]

        def matches(kind: str) -> bool:
            if kind == "integer":
                return isinstance(value, int) and not isinstance(value, bool)
            if kind == "number":
                return isinstance(value, (int, float)) and not isinstance(value, bool)
            return isinstance(value, JSON_TYPES[kind])

        if not any(matches(kind) for kind in kinds):
            return [f"{path}: expected {kinds}, got {type(value).__name__}"]
    if "enum" in schema and value not in schema["enum"]:
        errors.append(f"{path}: {value!r} not in {schema['enum']}")
    if isinstance(value, dict):
        for name in schema.get("required", []):
            if name not in value:
                errors.append(f"{path}: missing required {name!r}")
        properties = schema.get("properties", {})
        for name, item in value.items():
            if name in properties:
                errors.extend(schema_errors(properties[name], item, f"{path}.{name}"))
            elif isinstance(schema.get("additionalProperties"), dict):
                errors.extend(schema_errors(schema["additionalProperties"], item, f"{path}.{name}"))
    if isinstance(value, list) and isinstance(schema.get("items"), dict):
        for index, item in enumerate(value):
            errors.extend(schema_errors(schema["items"], item, f"{path}[{index}]"))
    return errors


def default_binary() -> Path:
    name = "sys-pulse-mcp.exe" if os.name == "nt" else "sys-pulse-mcp"
    return ROOT / "target" / "release" / name


class Client:
    def __init__(self, binary: Path) -> None:
        env = dict(os.environ)
        env.pop("SYS_PULSE_ALLOWED_BASES", None)
        self.process = subprocess.Popen(
            [str(binary), "--allow-dir", str(ROOT)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            env=env,
        )
        self.next_id = 0
        self.stderr_lines: list[str] = []
        threading.Thread(target=self._drain_stderr, daemon=True).start()

    def _drain_stderr(self) -> None:
        assert self.process.stderr is not None
        for line in self.process.stderr:
            self.stderr_lines.append(line.rstrip())

    def send(self, message: dict) -> None:
        assert self.process.stdin is not None
        self.process.stdin.write(json.dumps(message) + "\n")
        self.process.stdin.flush()

    def notify(self, method: str, params: dict | None = None) -> None:
        message: dict = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            message["params"] = params
        self.send(message)

    def request(self, method: str, params: dict | None = None) -> dict:
        self.next_id += 1
        request_id = self.next_id
        message: dict = {"jsonrpc": "2.0", "id": request_id, "method": method}
        if params is not None:
            message["params"] = params
        self.send(message)
        result: dict = {}

        def read() -> None:
            assert self.process.stdout is not None
            for line in self.process.stdout:
                line = line.strip()
                if not line:
                    continue
                try:
                    payload = json.loads(line)
                except json.JSONDecodeError:
                    result["error"] = f"non-JSON line on stdout: {line[:200]!r}"
                    return
                if payload.get("id") == request_id:
                    result["payload"] = payload
                    return

        reader = threading.Thread(target=read, daemon=True)
        reader.start()
        reader.join(TIMEOUT_SECS)
        if "error" in result:
            raise AssertionError(result["error"])
        if "payload" not in result:
            raise AssertionError(f"{method}: no response within {TIMEOUT_SECS}s")
        payload = result["payload"]
        if "error" in payload:
            raise AssertionError(f"{method}: JSON-RPC error {payload['error']}")
        return payload["result"]

    def call_tool(self, name: str, arguments: dict) -> dict:
        return self.request("tools/call", {"name": name, "arguments": arguments})

    def close(self) -> None:
        if self.process.stdin:
            self.process.stdin.close()
        try:
            self.process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            self.process.kill()


def main() -> int:
    binary = Path(sys.argv[1]) if len(sys.argv) > 1 else default_binary()
    if not binary.exists():
        print(f"FAIL: server binary not found at {binary}; run `cargo build --release` first")
        return 1

    client = Client(binary)
    checks: list[tuple[str, bool, str]] = []

    def check(name: str, condition: bool, detail: str = "") -> None:
        checks.append((name, condition, detail))

    try:
        init = client.request(
            "initialize",
            {
                "protocolVersion": "2025-06-18",
                "capabilities": {},
                "clientInfo": {"name": "sys-pulse-smoke-test", "version": "0"},
            },
        )
        client.notify("notifications/initialized")
        check("initialize returns server info", init.get("serverInfo", {}).get("name") == "sys-pulse-mcp")
        check("server instructions mention allowed-bases", "sys://config/allowed-bases" in (init.get("instructions") or ""))

        tools = {tool["name"]: tool for tool in client.request("tools/list")["tools"]}
        check(
            "every tool advertises an object outputSchema",
            all((t.get("outputSchema") or {}).get("type") == "object" for t in tools.values()),
        )
        schema_failures: list[str] = []

        def call(name: str, arguments: dict) -> dict:
            result = client.call_tool(name, arguments)
            content = result.get("structuredContent")
            if not result.get("isError") and name in tools:
                schema = tools[name].get("outputSchema") or {}
                for error in schema_errors(schema, content):
                    schema_failures.append(f"{name}{json.dumps(arguments)}: {error}")
            return result

        check("all tools listed", EXPECTED_TOOLS <= tools.keys(), f"got {sorted(tools)}")
        check(
            "every tool is annotated read-only",
            all((t.get("annotations") or {}).get("readOnlyHint") is True for t in tools.values()),
        )
        check(
            "port_check description no longer claims loopback probing",
            "loopback" not in tools.get("port_check", {}).get("description", "").lower(),
        )

        resources = {r["uri"] for r in client.request("resources/list")["resources"]}
        check("resources listed", EXPECTED_RESOURCES <= resources, f"got {sorted(resources)}")

        bases_result = client.request("resources/read", {"uri": "sys://config/allowed-bases"})
        bases = json.loads(bases_result["contents"][0]["text"])
        check("allowed-bases lists one base", len(bases.get("allowed_bases", [])) == 1, str(bases))
        check(
            "allowed-bases path has no verbatim prefix",
            not any(b.startswith("\\\\?\\") for b in bases.get("allowed_bases", [])),
        )

        overview = call("system_overview", {})
        check(
            "system_overview returns cpu_count",
            not overview.get("isError") and "cpu_count" in (overview.get("structuredContent") or {}),
        )

        processes = call("top_processes", {"limit": 3})
        process_rows = (processes.get("structuredContent") or {}).get("processes", [])
        check(
            "top_processes reports machine-normalized CPU",
            bool(process_rows) and all("cpu_percent_of_machine" in row for row in process_rows),
        )
        compact = call("top_processes", {"limit": 3, "compact": True})
        compact_rows = (compact.get("structuredContent") or {}).get("processes", [])
        check("compact top_processes returns a ranked list", len(compact_rows) == 3, str(compact_rows))

        snapshot = client.request("resources/read", {"uri": "sys://telemetry/snapshot"})
        snapshot_data = json.loads(snapshot["contents"][0]["text"])
        check(
            "snapshot resource omits raw trend samples",
            "trends" in snapshot_data and "samples" not in snapshot_data["trends"],
        )

        grouped = call("top_processes", {"limit": 5, "group_by_name": True, "compact": True})
        grouped_rows = (grouped.get("structuredContent") or {}).get("processes", [])
        check(
            "group_by_name returns process_count per name",
            bool(grouped_rows) and all("process_count" in row for row in grouped_rows),
        )

        listeners = call("port_check", {"compact": True})
        listener_data = listeners.get("structuredContent") or {}
        check(
            "port_check without ports lists listeners",
            not listeners.get("isError") and "listening_port_count" in listener_data,
            str(listener_data)[:300],
        )

        network = call("network_io", {"window_ms": 300})
        network_data = network.get("structuredContent") or {}
        check(
            "network_io reports throughput totals",
            not network.get("isError") and "total_received_bytes_per_sec" in network_data,
            str(network_data)[:300],
        )
        disk_io = call("disk_io", {"window_ms": 300, "compact": True})
        disk_data = disk_io.get("structuredContent") or {}
        check(
            "disk_io reports read/write totals",
            not disk_io.get("isError") and "total_written_bytes_per_sec" in disk_data,
            str(disk_data)[:300],
        )
        bad_window = client.call_tool("network_io", {"window_ms": 1})
        check(
            "out-of-range window is a structured INVALID_WINDOW error",
            (bad_window.get("structuredContent") or {}).get("error_code") == "INVALID_WINDOW",
        )
        call("disk_usage", {})
        call("gpu_telemetry", {"compact": True})

        # CI runners and VMs often expose no sensors, so either outcome is valid.
        sensors = call("sensors", {"compact": True})
        sensor_data = sensors.get("structuredContent") or {}
        check(
            "sensors returns readings or SENSORS_UNAVAILABLE",
            ("sensor_count" in sensor_data and not sensors.get("isError"))
            or sensor_data.get("error_code") == "SENSORS_UNAVAILABLE",
            str(sensor_data)[:300],
        )
        locks = call("file_locks", {"path": "Cargo.toml"})
        lock_data = locks.get("structuredContent") or {}
        check(
            "file_locks inspects a file beneath the allowed base",
            ("holders" in lock_data and not locks.get("isError"))
            or (sys.platform == "darwin" and lock_data.get("error_code") == "FILE_LOCKS_UNSUPPORTED"),
            str(lock_data)[:300],
        )
        outside_lock = client.call_tool("file_locks", {"path": "../outside.txt"})
        check(
            "file_locks rejects paths outside the allowed bases",
            (outside_lock.get("structuredContent") or {}).get("error_code") == "INVALID_PATH",
        )

        bad_ports = client.call_tool("port_check", {"ports": []})
        check(
            "empty port list is a structured INVALID_PORTS error",
            bad_ports.get("isError") is True
            and (bad_ports.get("structuredContent") or {}).get("error_code") == "INVALID_PORTS",
        )

        bad_path = client.call_tool("repo_status", {"path": "../outside"})
        check(
            "parent traversal is a structured INVALID_PATH error",
            (bad_path.get("structuredContent") or {}).get("error_code") == "INVALID_PATH",
        )

        missing = client.call_tool("repo_status", {"path": "definitely-missing-folder"})
        missing_content = missing.get("structuredContent") or {}
        check(
            "PATH_NOT_ALLOWED message points at allowed-bases",
            missing_content.get("error_code") == "PATH_NOT_ALLOWED"
            and "sys://config/allowed-bases" in missing_content.get("message", ""),
            str(missing_content),
        )

        if (ROOT / ".git").exists():
            repo = call("repo_status", {"path": "."})
            check(
                "repo_status '.' inspects this repository",
                not repo.get("isError") and "dirty_file_count" in (repo.get("structuredContent") or {}),
                str(repo.get("structuredContent")),
            )
        if (ROOT / ".git").exists():
            pulse = call("workspace_pulse", {"path": ".", "extra_caches": ["scripts"]})
            pulse_data = pulse.get("structuredContent") or {}
            check(
                "workspace_pulse sizes extra_caches folders",
                (pulse_data.get("build_caches") or {}).get("scripts", {}).get("exists") is True,
                str(pulse_data)[:300],
            )
        bad_cache = client.call_tool("workspace_pulse", {"path": ".", "extra_caches": ["../x"]})
        check(
            "path-like extra_caches is a structured INVALID_CACHE_NAME error",
            (bad_cache.get("structuredContent") or {}).get("error_code") == "INVALID_CACHE_NAME",
        )
        check(
            "successful results match each tool's outputSchema",
            not schema_failures,
            "; ".join(schema_failures[:5]),
        )
    except AssertionError as error:
        check("protocol exchange", False, str(error))
    finally:
        client.close()

    failed = 0
    for name, passed, detail in checks:
        print(f"{'PASS' if passed else 'FAIL'}  {name}" + (f"  ({detail})" if detail and not passed else ""))
        failed += 0 if passed else 1
    if failed and client.stderr_lines:
        print("--- server stderr (last 20 lines) ---")
        print("\n".join(client.stderr_lines[-20:]))
    print(f"{'FAIL' if failed else 'PASS'}: {len(checks) - failed}/{len(checks)} checks passed")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
