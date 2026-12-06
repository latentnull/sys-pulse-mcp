# Contributing to sys-pulse-mcp

Thanks for helping. Bug reports, new diagnostics, platform fixes, and docs are
all welcome. For anything larger than a small fix, open an issue first so the
design can be agreed before you write code.

## Ground rules

These keep the server safe to hand to an AI agent. Pull requests that break them
will not be merged.

- **Every tool stays read-only** (`read_only_hint = true`): no writes, deletes,
  process signals, or config changes.
- **No shell invocation.** Run external programs (only Git today) with argument
  arrays.
- **Repository paths go through `resolve_repo_path`** so they stay inside the
  allowlist.
- **Never write to stdout** outside rmcp; it carries JSON-RPC. Log to stderr
  with `tracing`.
- **Host access lives behind `TelemetryProvider`.** Add the real implementation
  to `SystemTelemetryProvider` and a deterministic one to `MockTelemetryProvider`
  so handlers stay testable without specific hardware.
- **Bound every input** (counts, sizes, time windows) and return
  `CallToolResult::structured_error` with an `error_code` for bad input.

## Development setup

Install Rust 1.95 or newer, then:

```sh
cargo build
cargo test
```

On Windows without the Visual Studio C++ Build Tools, see the GNU toolchain
notes in the [README](README.md#build-and-run).

## Checks to run before opening a pull request

CI runs all of these on Ubuntu and Windows:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release
python scripts/smoke_test.py      # end-to-end MCP stdio check
python scripts/validate_skill.py  # skill, .mcp.json, trigger evals, manifests
cargo deny check                  # optional locally; CI runs it
```

## Adding or changing a tool

Update all of these in the same pull request:

1. The handler and its input struct in `src/tools.rs`, with a "use when"
   sentence in the description.
2. Its output schema in `src/schemas.rs`. `required` may only list fields that
   every successful variant (compact and full) returns.
3. Unit tests using `MockTelemetryProvider`, plus a smoke-test check in
   `scripts/smoke_test.py` if it touches real host APIs.
4. The skill: workflows in `.claude/skills/sys-pulse-diagnostics/SKILL.md` and
   any new `error_code` in `references/error-codes.md`.
5. The tool table in `README.md` and an entry in `CHANGELOG.md`.

## Commit messages

Use [Conventional Commits](https://www.conventionalcommits.org/) with a scope,
matching the history: `feat(diagnostics): add network_io tool`,
`fix(security): mask URL credentials`. Group related changes and list them as
bullets in the commit body.

## License

By contributing, you agree that your contributions are dual licensed under the
MIT and Apache-2.0 licenses, as described in the [README](README.md#license),
without any additional terms or conditions.
