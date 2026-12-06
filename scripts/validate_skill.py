#!/usr/bin/env python3
"""Validate Claude Code skills and MCP config in this repository.

Checks every folder under .claude/skills/ for naming, frontmatter, size, and link
conventions, validates .mcp.json, sanity-checks evals/trigger-prompts.json, and
checks that the plugin, MCP bundle, and MCP Registry manifests match Cargo.toml.
Standard library only. Exit code 0 = pass (warnings allowed), 1 = errors found.

Usage: python scripts/validate_skill.py [repo_root]
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path

KEBAB = re.compile(r"^[a-z0-9]+(?:-[a-z0-9]+)*$")
LINK = re.compile(r"\[[^\]]*\]\(([^)\s]+)\)")
SECRET_KEY = re.compile(r"(token|secret|password|api[_-]?key|auth)", re.IGNORECASE)
MAX_NAME = 64
MAX_DESCRIPTION = 1024
WARN_LINES = 300
MAX_LINES = 500


class Report:
    def __init__(self) -> None:
        self.errors: list[str] = []
        self.warnings: list[str] = []

    def error(self, message: str) -> None:
        self.errors.append(message)

    def warn(self, message: str) -> None:
        self.warnings.append(message)


def parse_frontmatter(text: str) -> dict[str, str] | None:
    """Parse simple `key: value` YAML frontmatter (single-line scalar values)."""
    if not text.startswith("---\n") and not text.startswith("---\r\n"):
        return None
    lines = text.splitlines()
    fields: dict[str, str] = {}
    for line in lines[1:]:
        if line.strip() == "---":
            return fields
        match = re.match(r"^([A-Za-z0-9_-]+):\s*(.*)$", line)
        if match:
            value = match.group(2).strip()
            if len(value) >= 2 and value[0] == value[-1] and value[0] in "\"'":
                value = value[1:-1]
            fields[match.group(1)] = value
    return None


def check_skill(folder: Path, root: Path, report: Report) -> None:
    rel = folder.relative_to(root).as_posix()
    if not KEBAB.match(folder.name):
        report.error(f"{rel}: folder name must be kebab-case (lowercase, digits, hyphens)")

    entries = {child.name for child in folder.iterdir()}
    if "SKILL.md" not in entries:
        wrong = [name for name in entries if name.lower() == "skill.md"]
        if wrong:
            report.error(f"{rel}: found {wrong[0]!r}; the file must be named exactly SKILL.md")
        else:
            report.error(f"{rel}: missing SKILL.md")
        return
    if "README.md" in entries:
        report.error(f"{rel}: README.md inside a skill folder conflicts with SKILL.md")

    skill_file = folder / "SKILL.md"
    text = skill_file.read_text(encoding="utf-8")
    fields = parse_frontmatter(text)
    if fields is None:
        report.error(f"{rel}/SKILL.md: missing or unterminated YAML frontmatter")
        return

    name = fields.get("name", "")
    description = fields.get("description", "")
    if not name:
        report.error(f"{rel}/SKILL.md: frontmatter 'name' is required")
    else:
        if len(name) > MAX_NAME:
            report.error(f"{rel}/SKILL.md: name is {len(name)} chars (max {MAX_NAME})")
        if not KEBAB.match(name):
            report.error(f"{rel}/SKILL.md: name {name!r} must be kebab-case")
        if name != folder.name:
            report.error(f"{rel}/SKILL.md: name {name!r} does not match folder {folder.name!r}")
    if not description:
        report.error(f"{rel}/SKILL.md: frontmatter 'description' is required")
    else:
        if len(description) > MAX_DESCRIPTION:
            report.error(
                f"{rel}/SKILL.md: description is {len(description)} chars (max {MAX_DESCRIPTION})"
            )
        if "use when" not in description.lower():
            report.warn(f"{rel}/SKILL.md: description should say when to use it ('Use when ...')")
    for key, value in (("name", name), ("description", description)):
        if "<" in value or ">" in value:
            report.error(f"{rel}/SKILL.md: {key} must not contain '<' or '>'")

    line_count = text.count("\n") + 1
    if line_count > MAX_LINES:
        report.error(f"{rel}/SKILL.md: {line_count} lines; move detail into references/")
    elif line_count > WARN_LINES:
        report.warn(f"{rel}/SKILL.md: {line_count} lines; consider moving detail into references/")

    for markdown in folder.rglob("*.md"):
        for target in LINK.findall(markdown.read_text(encoding="utf-8")):
            if re.match(r"^[a-z]+:", target) or target.startswith("#"):
                continue
            path = (markdown.parent / target.split("#", 1)[0]).resolve()
            if not path.exists():
                report.error(f"{markdown.relative_to(root).as_posix()}: broken link {target!r}")


def check_mcp_config(root: Path, report: Report) -> None:
    config_path = root / ".mcp.json"
    if not config_path.exists():
        report.warn(".mcp.json not found; the skill's MCP server is not registered for Claude Code")
        return
    try:
        config = json.loads(config_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as error:
        report.error(f".mcp.json: invalid JSON ({error})")
        return
    servers = config.get("mcpServers")
    if not isinstance(servers, dict) or not servers:
        report.error(".mcp.json: 'mcpServers' must be a non-empty object")
        return
    for name, server in servers.items():
        if not isinstance(server, dict) or not server.get("command"):
            report.error(f".mcp.json: server {name!r} needs a 'command'")
            continue
        for key, value in (server.get("env") or {}).items():
            if SECRET_KEY.search(key) and isinstance(value, str) and "${" not in value:
                report.error(
                    f".mcp.json: env {key!r} in server {name!r} looks like a hardcoded secret; "
                    "use ${VAR} expansion instead"
                )


def check_evals(root: Path, report: Report) -> None:
    evals_path = root / "evals" / "trigger-prompts.json"
    if not evals_path.exists():
        report.warn("evals/trigger-prompts.json not found; no trigger test cases")
        return
    try:
        cases = json.loads(evals_path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as error:
        report.error(f"evals/trigger-prompts.json: invalid JSON ({error})")
        return
    skills = {p.name for p in (root / ".claude" / "skills").glob("*") if p.is_dir()}
    for skill, groups in cases.items():
        if skill not in skills:
            report.error(f"evals/trigger-prompts.json: unknown skill {skill!r}")
            continue
        for kind in ("should_trigger", "should_not_trigger"):
            prompts = groups.get(kind) if isinstance(groups, dict) else None
            if not isinstance(prompts, list) or len(prompts) < 3:
                report.error(f"evals/trigger-prompts.json: {skill}.{kind} needs at least 3 prompts")


def load_json(path: Path, root: Path, report: Report) -> dict | None:
    rel = path.relative_to(root).as_posix()
    if not path.is_file():
        report.error(f"{rel}: file is missing")
        return None
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as error:
        report.error(f"{rel}: invalid JSON ({error})")
        return None
    if not isinstance(data, dict):
        report.error(f"{rel}: top level must be an object")
        return None
    return data


def check_distribution(root: Path, report: Report) -> None:
    """Keep every distribution manifest in step with Cargo.toml and the tool list."""
    cargo = (root / "Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"([^"]+)"', cargo, re.MULTILINE)
    if not match:
        report.error("Cargo.toml: no package version found")
        return
    version = match.group(1)

    plugin = load_json(root / ".claude-plugin" / "plugin.json", root, report)
    if plugin is not None and plugin.get("version") != version:
        report.error(f".claude-plugin/plugin.json: version must be {version}")

    marketplace = load_json(root / ".claude-plugin" / "marketplace.json", root, report)
    if marketplace is not None:
        names = [entry.get("name") for entry in marketplace.get("plugins", [])]
        if plugin is not None and plugin.get("name") not in names:
            report.error(".claude-plugin/marketplace.json: must list the plugin from plugin.json")

    bundle = load_json(root / "packaging" / "mcpb" / "manifest.json", root, report)
    if bundle is not None:
        if bundle.get("version") != version:
            report.error(f"packaging/mcpb/manifest.json: version must be {version}")
        source = (root / "src" / "tools.rs").read_text(encoding="utf-8")
        tools = set(re.findall(r"#\[tool\(.*?async fn (\w+)\(", source, re.DOTALL))
        listed = {tool.get("name") for tool in bundle.get("tools", [])}
        if tools != listed:
            report.error(
                "packaging/mcpb/manifest.json: tools must match src/tools.rs "
                f"(missing {sorted(tools - listed)}, extra {sorted(listed - tools)})"
            )

    registry = load_json(root / "server.json", root, report)
    if registry is not None:
        if registry.get("version") != version:
            report.error(f"server.json: version must be {version}")
        if len(registry.get("description", "")) > 100:
            report.error("server.json: description must be at most 100 characters")
        name = registry.get("name", "")
        readme = (root / "README.md").read_text(encoding="utf-8")
        if f"mcp-name: {name}" not in readme:
            report.error(f"README.md: needs a visible `mcp-name: {name}` line for crates.io ownership")
        for package in registry.get("packages", []):
            if package.get("registryType") == "cargo" and package.get("version") != version:
                report.error(f"server.json: cargo package version must be {version}")


def main() -> int:
    root = Path(sys.argv[1] if len(sys.argv) > 1 else Path(__file__).resolve().parent.parent)
    report = Report()
    skills_dir = root / ".claude" / "skills"
    folders = sorted(p for p in skills_dir.glob("*") if p.is_dir()) if skills_dir.is_dir() else []
    if not folders:
        report.error(".claude/skills/ contains no skill folders")
    for folder in folders:
        check_skill(folder, root, report)
    check_mcp_config(root, report)
    check_evals(root, report)
    check_distribution(root, report)

    for warning in report.warnings:
        print(f"WARN  {warning}")
    for error in report.errors:
        print(f"ERROR {error}")
    status = "FAIL" if report.errors else "PASS"
    print(
        f"{status}: {len(folders)} skill(s), {len(report.errors)} error(s), "
        f"{len(report.warnings)} warning(s)"
    )
    return 1 if report.errors else 0


if __name__ == "__main__":
    sys.exit(main())
