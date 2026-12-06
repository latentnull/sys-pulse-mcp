# Security policy

sys-pulse-mcp is designed to be safe to hand to an AI agent: it can observe the
local machine but never change it. This document states those guarantees, what
is deliberately out of scope, and how to report a problem.

## Supported versions

Security fixes land on `main` and ship in the next release. Only the latest
release is supported.

| Version | Supported |
| --- | --- |
| Latest release (currently 0.9.x) | Yes |
| Older releases | No; please upgrade |

## Guarantees

- **Read-only.** Every tool is annotated `readOnlyHint: true` and performs no
  writes, deletions, process signals, or configuration changes.
- **No shell.** The server never invokes a shell. Git runs with argument arrays,
  `GIT_OPTIONAL_LOCKS=0`, and `core.fsmonitor=false`, so inspecting a repository
  does not take locks or execute repository-configured hooks or monitors.
- **Repository allowlist.** Repository paths must be relative, cannot contain
  `..` or a root/drive prefix, and must canonicalize to a directory beneath a
  configured base (`--allow-dir` / `SYS_PULSE_ALLOWED_BASES`). Symlinks are not
  followed when sizing build caches.
- **Local only.** The server speaks MCP over stdio. It opens no listening
  sockets and makes no network connections; `port_check` reads the OS socket
  table and never connects to a port.
- **Secret masking.** Process command lines returned by `port_check` have
  secret-looking flag values, `NAME=value` secrets, and URL credentials replaced
  with `***`. Masking is best-effort and errs toward over-redaction.
- **Bounded work.** Inputs are capped (100 processes, 64 ports, 256 listed
  listeners, 5-second I/O windows, 16 extra cache names) so a single request
  cannot run unbounded.

## Out of scope

- The server reports information the OS already exposes to the user running
  it, such as process names, command lines, and listening ports. Anyone who can
  call its tools sees that information; run it only for clients you trust.
- Masking cannot recognize every secret format. Do not rely on it as the only
  protection for credentials passed on command lines.
- `diagnose_bottleneck` and `pre_push_check` return prompts that embed live
  telemetry; the MCP client decides what to do with them.

## Reporting a vulnerability

Please **do not open a public issue** for security problems. Report privately
through GitHub's
[private vulnerability reporting](https://github.com/latentnull/sys-pulse-mcp/security/advisories/new)
(Security tab → "Report a vulnerability").

Include the version or commit, your OS, the tool or resource involved, and a
minimal reproduction. You can expect an acknowledgement within a week. Once a
fix is released, the advisory will be published with credit unless you prefer
to stay anonymous.
