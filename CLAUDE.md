# sys-pulse-mcp

Rust stdio MCP server for read-only local diagnostics. See README.md for tools and config.

## Commands

- `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test` (CI runs all three on Ubuntu and Windows)
- `cargo build --release` then `python scripts/smoke_test.py` for an end-to-end stdio check
- `python scripts/validate_skill.py` after editing anything under `.claude/skills/`, `.claude-plugin/`, `packaging/`, `.mcp.json`, `server.json`, or `evals/`
- `claude plugin validate .` after editing `.claude-plugin/` (the CLAUDE.md-at-root warning is expected)

## Rules

- Never write to stdout outside rmcp; it carries JSON-RPC. Logs go to stderr via `tracing`.
- Every tool stays read-only (`read_only_hint = true`); no shell invocation, Git via argument arrays only.
- Repository paths must go through `resolve_repo_path` (relative, inside an allowed base).
- Tool failures return `CallToolResult::structured_error` with an `error_code`; add new codes to `.claude/skills/sys-pulse-diagnostics/references/error-codes.md`.
- A version bump updates `Cargo.toml`, `.claude-plugin/plugin.json`, `packaging/mcpb/manifest.json`, and `server.json` together; adding or removing a tool updates the bundle manifest's `tools` list.
- When changing a tool's behavior, description, or `compact` output, update the skill (`SKILL.md` workflows) and README tool table in the same change.
- Host-dependent code lives behind `TelemetryProvider`; tests use `MockTelemetryProvider`.
