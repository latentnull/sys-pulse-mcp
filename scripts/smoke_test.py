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
}
EXPECTED_RESOURCES = {
    "sys://telemetry/snapshot",
    "sys://telemetry/trends",
    "sys://config/allowed-bases",
}
TIMEOUT_SECS = 30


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

        overview = client.call_tool("system_overview", {})
        check(
            "system_overview returns cpu_count",
            not overview.get("isError") and "cpu_count" in (overview.get("structuredContent") or {}),
        )

        processes = client.call_tool("top_processes", {"limit": 3})
        process_rows = (processes.get("structuredContent") or {}).get("processes", [])
        check(
            "top_processes reports machine-normalized CPU",
            bool(process_rows) and all("cpu_percent_of_machine" in row for row in process_rows),
        )
        compact = client.call_tool("top_processes", {"limit": 3, "compact": True})
        compact_rows = (compact.get("structuredContent") or {}).get("processes", [])
        check("compact top_processes returns a ranked list", len(compact_rows) == 3, str(compact_rows))

        snapshot = client.request("resources/read", {"uri": "sys://telemetry/snapshot"})
        snapshot_data = json.loads(snapshot["contents"][0]["text"])
        check(
            "snapshot resource omits raw trend samples",
            "trends" in snapshot_data and "samples" not in snapshot_data["trends"],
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
            repo = client.call_tool("repo_status", {"path": "."})
            check(
                "repo_status '.' inspects this repository",
                not repo.get("isError") and "dirty_file_count" in (repo.get("structuredContent") or {}),
                str(repo.get("structuredContent")),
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
