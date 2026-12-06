# sys-pulse-mcp

[![CI](https://github.com/latentnull/sys-pulse-mcp/actions/workflows/ci.yml/badge.svg)](https://github.com/latentnull/sys-pulse-mcp/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/latentnull/sys-pulse-mcp)](https://github.com/latentnull/sys-pulse-mcp/releases/latest)
[![crates.io](https://img.shields.io/crates/v/sys-pulse-mcp)](https://crates.io/crates/sys-pulse-mcp)
[![License: MIT OR Apache-2.0](https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue)](#license)

A read-only, stdio-based [Model Context Protocol](https://modelcontextprotocol.io/)
server for local system telemetry, Git status, and practical diagnostics. Built
with Rust, [`rmcp`](https://crates.io/crates/rmcp), Tokio, and `sysinfo`.

## Features

- Current CPU, memory, swap, operating-system, and uptime telemetry.
- A background sampler with a bounded 150-sample history (about five minutes
  at the default two-second interval), rolling statistics, CPU p95, and memory
  growth rate.
- Mounted disk usage and top-process inspection by CPU or resident memory.
- Local TCP listening-port attribution to PIDs, process names, and command
  lines, with a graceful fallback when the operating system withholds details.
- Optional NVIDIA GPU telemetry through NVML, and hardware temperature sensors.
- "Which process has this file open?" lookups for Windows and Linux.
- Allowlisted Git repository status, build-cache sizing, and unpushed commit
  counts.
- Compact output options for verbose diagnostic tools.
- Structured diagnosis and pre-push prompt workflows.
- Stdio JSON-RPC is kept on stdout; diagnostic and sampler logs go to stderr.

See [docs/examples.md](docs/examples.md) for example sessions: a port already in
use, a file the build cannot overwrite, and a slow build traced to heat and
antivirus.

## Install

### Claude Code plugin

The plugin bundles the MCP server configuration with the
`sys-pulse-diagnostics` skill. It runs the `sys-pulse-mcp` binary from `PATH`,
so install the binary first (see [From crates.io](#from-cratesio) or
[Release archives](#release-archives)), then in Claude Code:

```text
/plugin marketplace add latentnull/sys-pulse-mcp
/plugin install sys-pulse@sys-pulse
```

Set `SYS_PULSE_BIN` to use a binary that is not on `PATH`, and
`SYS_PULSE_ALLOWED_BASES` to allow repositories outside the project directory.

### Claude Desktop bundle

Each release from v0.9.0 on attaches `sys-pulse-mcp-<version>.mcpb`, an
[MCP Bundle](https://github.com/modelcontextprotocol/mcpb) with binaries for
Windows (x86_64, which also runs on ARM64 under emulation), macOS (universal),
and Linux (x86_64). Open it with Claude Desktop to
install; it asks which folders the repository tools may inspect.

### From crates.io

With a Rust toolchain, install from [crates.io](https://crates.io/crates/sys-pulse-mcp).
`cargo binstall` downloads the matching release binary rather than compiling:

```sh
cargo install sys-pulse-mcp      # build from source
cargo binstall sys-pulse-mcp     # prebuilt binary via cargo-binstall
```

Both put `sys-pulse-mcp` on `PATH` under `~/.cargo/bin`. Run
`sys-pulse-mcp --version` to confirm the install.

### Release archives

Prebuilt binaries for Windows, Linux, and macOS on both x86_64 and ARM64
(Apple silicon) are attached to each [GitHub Release](https://github.com/latentnull/sys-pulse-mcp/releases),
with a `.sha256` checksum next to every archive. Extract the archive and point
your MCP client (or `SYS_PULSE_BIN` in `.mcp.json`) at the `sys-pulse-mcp`
binary inside. (Releases before v0.9.0 cover x86_64 Windows and Linux and Apple
silicon only.)

Release archives and bundles carry GitHub build provenance attestations, so you
can check that a download was built by this repository's release workflow:

```sh
gh attestation verify sys-pulse-mcp-v0.9.0-x86_64-unknown-linux-gnu.tar.gz --repo latentnull/sys-pulse-mcp
```

### MCP Registry

The server is described for the [MCP Registry](https://registry.modelcontextprotocol.io)
in [`server.json`](server.json), with both the crates.io package and the MCP
bundle. Registry ownership marker:

- mcp-name: io.github.latentnull/sys-pulse-mcp

## Requirements

- Rust 1.95 or newer to build from source (the `rust-version` in `Cargo.toml`,
  checked in CI).
- Git on `PATH` for repository tools, resources, and prompts.
- NVIDIA drivers/NVML and a supported NVIDIA GPU only for `gpu_telemetry`.
  Other tools work without NVIDIA hardware.

## Build and run

```powershell
cargo build --release
cargo run --release -- --allow-dir C:\Work\Projects
```

On Windows, the default MSVC toolchain needs the Visual Studio C++ Build Tools.
Without them, use the GNU toolchain
(`rustup default stable-x86_64-pc-windows-gnu`) plus a MinGW-w64 distribution
such as WinLibs (`winget install BrechtSanders.WinLibs.POSIX.UCRT`): the
Windows crates need MinGW's `dlltool` and `as` on `PATH`, which the Rust GNU
toolchain does not ship.

`--allow-dir <path>` may be repeated to authorize multiple repository roots;
trailing bare paths (`sys-pulse-mcp C:\Work D:\Repos`) are allowed too.
When no CLI paths are supplied, the server reads `SYS_PULSE_ALLOWED_BASES`
(platform-separated paths); if that variable is unset, it uses the process
working directory. Configured directories are canonicalized and validated at
startup. Repository lookups reject absolute paths, parent traversal, and paths
that resolve outside those bases.

Use `--sample-interval-secs <seconds>` to change the background sampling
interval (1–3600 seconds; default 2). The equivalent environment variable is
`SYS_PULSE_SAMPLE_INTERVAL_SECS`.

The server communicates over standard input/output and is intended to be
launched by an MCP client. Do not pipe other application output to stdout.
Tracing output is configured to stderr.

## MCP tools

All tools are read-only, use object-shaped JSON input schemas, and advertise an
MCP `outputSchema` describing their structured result (`src/schemas.rs`).

| Tool | Input | Result |
| --- | --- | --- |
| `system_overview` | `{}` | CPU count and usage, total/available RAM, OS details, host name, and uptime. |
| `disk_usage` | `{}` | Mounted disks with filesystem, mount point, and total/available bytes. |
| `repo_status` | `{"path":"relative/repo"}` | Canonical path, branch, dirty-file count, and latest commit summary. |
| `top_processes` | `{"limit":10,"sort":"cpu","group_by_name":true,"compact":true}` | Up to 100 processes, ordered by `cpu` or `memory`; limit defaults to 10. Each entry has per-core `cpu_usage_percent`, machine-wide `cpu_percent_of_machine`, and `parent_pid`/`parent_name`. `group_by_name` sums same-named processes. `compact` keeps the ranked list with only pid or process count, name, and the sort metric. |
| `port_check` | `{"ports":[80,443],"compact":true}` | Listening state, bound local addresses, and owning process for requested local TCP ports (IPv4 and IPv6). Omit `ports` to list every listener (up to 256). Secret-looking command-line values are masked. `compact` omits names, addresses, and command lines. |
| `gpu_telemetry` | `{"compact":true}` | NVIDIA GPU name, VRAM, temperature, and utilization using NVML. `compact` returns a short per-device summary. |
| `workspace_pulse` | `{"path":"relative/repo","extra_caches":["out"],"compact":true}` | Allowlisted Git status, unpushed count when an upstream is configured, and sizes of top-level build caches (`target`, `node_modules`, `.venv`, `dist`, `.next`, `build`, `__pycache__`, `.gradle`, `.turbo`, plus `extra_caches`). |
| `network_io` | `{"window_ms":1000,"compact":true}` | Per-interface receive/transmit bytes per second over a 100–5000 ms window, plus totals since boot. Idle interfaces hidden unless `include_idle`. |
| `disk_io` | `{"window_ms":1000,"compact":true}` | Per-disk read/write bytes per second over a 100–5000 ms window, plus totals since boot. |
| `sensors` | `{"compact":true}` | Hardware temperature sensors, hottest first, with max and critical thresholds and a `normal`/`hot`/`critical` status. `compact` returns the count and hottest reading. |
| `file_locks` | `{"path":"relative/file-or-folder"}` | Processes holding a file, or files beneath a folder, open: PID, name, and kind. Windows uses the Restart Manager; Linux scans `/proc`; other platforms return `FILE_LOCKS_UNSUPPORTED`. |

`port_check` inspects local listening sockets and their owners; it does not
probe remote hosts. At most 64 ports may be requested per call. If the operating
system does not expose a socket's PID or process details, the result indicates
that elevated permissions may be required. `gpu_telemetry` returns a structured
tool-level error (`GPU_TELEMETRY_UNAVAILABLE`) when NVML or a supported NVIDIA
GPU is unavailable. Invalid or non-repository paths likewise return structured
tool-level errors instead of failing the MCP protocol request.

`workspace_pulse` reports Git branch and dirty state, the number of commits
ahead of the configured upstream (or an explicit unconfigured status), and
sizes for the default cache folders plus any validated `extra_caches` names. It
only inspects those top-level directories and does not execute arbitrary shell
commands or follow symlinks. `file_locks` only reports holders: it never closes
handles or stops processes, takes the same allowlisted relative paths as the
repository tools, and skips symlinks when walking a folder. `network_io` and `disk_io` sleep for the requested
window on the blocking pool, so they never stall other requests.

## MCP resources

- `sys://telemetry/snapshot` provides a fresh JSON snapshot of CPU, memory, OS,
  host, uptime, and rolling trend statistics (summary only, without raw samples).
- `sys://telemetry/trends` provides the bounded recent CPU, memory, and swap
  samples and aggregate statistics, including CPU p95 and memory delta in
  MB/minute.
- `sys://config/allowed-bases` lists the configured allowed base directories
  and the relative-path rule, so a client can build valid repository paths.
- The `sys://repositories/{path}` resource template provides JSON Git status
  for a repository beneath an allowed base directory. The `{path}` value must
  be relative and cannot traverse outside configured roots.

## MCP prompts

- `diagnose_bottleneck` accepts required `symptom` and optional `workload`
  arguments. It combines the described symptom with current telemetry and
  guides a focused, read-only investigation.
- `pre_push_check` accepts a repository `path` relative to an allowed base and
  creates a read-only review prompt from the current branch, dirty-file count,
  and latest commit.

Both prompts return structured MCP `GetPromptResult` messages. They suggest
analysis and checks; they do not run shell commands or modify repositories.

## MCP client configuration

### Claude Code (project `.mcp.json` and skill)

This repository ships a project-scoped [`.mcp.json`](.mcp.json) and a
[`sys-pulse-diagnostics`](.claude/skills/sys-pulse-diagnostics/SKILL.md) skill
that teaches Claude when and how to use the tools. Build once with
`cargo build --release`, then open the folder in Claude Code and approve the
`sys-pulse` server when prompted. Defaults can be overridden with environment
variables set before launching Claude Code; no secrets are required.

| Variable | Default in `.mcp.json` | Purpose |
| --- | --- | --- |
| `SYS_PULSE_BIN` | `target/release/sys-pulse-mcp` | Path to the server binary. |
| `SYS_PULSE_ALLOWED_BASES` | `.` (this repository only) | Platform-separated (`;` on Windows, `:` elsewhere) directories whose repositories may be inspected. |
| `SYS_PULSE_SAMPLE_INTERVAL_SECS` | `2` | Background sampling interval, 1–3600 seconds. |

Clients can read the `sys://config/allowed-bases` resource to discover the
configured directories before passing a relative repository path.

### Other MCP clients

Example stdio-server configuration for an MCP client that accepts `command` and
`args`:

```json
{
  "mcpServers": {
    "sys-pulse": {
      "command": "C:\\Work\\Projects\\sys-pulse-mcp\\target\\release\\sys-pulse-mcp.exe",
      "args": [
        "--allow-dir",
        "C:\\Work\\Projects",
        "--sample-interval-secs",
        "2"
      ]
    }
  }
}
```

Repeat the `--allow-dir`, `<path>` pair in `args` to authorize additional
directories. Alternatively, omit those arguments and configure
`SYS_PULSE_ALLOWED_BASES` in the MCP client's `env` object.

## Architecture

- `src/main.rs` configures stderr-only tracing, parses CLI options, creates a
  shared telemetry provider, starts the background sampler, and serves the MCP
  service over rmcp's stdio transport.
- `src/telemetry.rs` defines the `TelemetryProvider` boundary, the host-backed
  `SystemTelemetryProvider`, the test-only deterministic mock provider, and
  the bounded sample history and trend calculations.
- `.claude/skills/sys-pulse-diagnostics/` teaches Claude which tools to call
  for common questions and how to recover from each `error_code`
  (`references/error-codes.md`).
- `src/tools.rs` contains typed tool and prompt routers, MCP resource handlers,
  allowlisted repository inspection, workspace cache sizing, and compact
  response formatting.

Tool, prompt, and resource handlers are async and run host inspection (CPU
sampling windows, process scans, Git) on Tokio's blocking pool, so a slow
inspection never stalls other MCP requests or the background sampler.

The provider boundary keeps host-dependent inspection out of MCP handlers so
their behavior can be tested deterministically without relying on a particular
machine or an NVIDIA GPU. The server performs no writes to inspected
repositories and invokes Git with argument arrays, never through a shell.

## Development

```powershell
cargo fmt --check
cargo clippy -- -D warnings
cargo test
cargo build --release
python scripts/smoke_test.py      # end-to-end MCP stdio check against the release binary
python scripts/validate_skill.py  # skill naming/frontmatter/links, .mcp.json, trigger evals
```

GitHub Actions runs formatting, Clippy (all targets), tests, and the smoke test
on Ubuntu and Windows with a shared build cache, checks the build on the
minimum supported Rust version, and validates the skill. Pushing a `v*` tag runs
the release workflow, which builds, smoke-tests, and publishes the binaries. Sample prompts that should and should not
trigger the skill live in [evals/trigger-prompts.json](evals/trigger-prompts.json).
See [CHANGELOG.md](CHANGELOG.md) for the versioned feature history.

## Contributing and security

Contributions are welcome; see [CONTRIBUTING.md](CONTRIBUTING.md) for setup,
checks, and commit conventions. To report a vulnerability, follow
[SECURITY.md](SECURITY.md) rather than opening a public issue.

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or
  <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
