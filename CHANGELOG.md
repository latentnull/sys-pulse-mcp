# Changelog

## Initial Release — System Inspection

- feat(server): add a stdio MCP server with `system_overview`, `disk_usage`, and allowlisted `repo_status` tools.
- feat(security): validate repository paths against canonicalized allowed base directories and return structured tool errors.
- ci(github-actions): run formatting, Clippy, and unit tests on pushes and pull requests.

## v0.1 — MCP Resources & Prompts

- feat(mcp): expose a live `sys://telemetry/snapshot` resource and an allowlisted repository status resource template.
- feat(mcp): advertise tool, resource, and prompt capabilities to MCP clients.
- feat(mcp): add typed `diagnose_bottleneck` and `pre_push_check` prompt workflows with structured messages.

## v0.2 — Diagnostics & Configurable Allowlist

- feat(diagnostics): report top local processes sorted by CPU or resident memory, with a bounded optional result limit.
- feat(diagnostics): check bounded sets of TCP ports on loopback without probing remote hosts.
- feat(diagnostics): expose NVIDIA GPU VRAM, temperature, and utilization through NVML with a structured unavailable error.
- feat(config): accept repeatable `--allow-dir` paths and validate allowlist directories at startup, with `SYS_PULSE_ALLOWED_BASES` and the current directory as fallbacks.

## v0.3 — Documentation & Release History

- docs(readme): document all tools, resources, prompts, allowlist configuration, and MCP client setup.
- docs(changelog): organize feature history by version with Conventional Commit entries.

## v0.4 — Background Telemetry Trends

- feat(telemetry): sample CPU, memory, and swap on a configurable background interval into a bounded 150-sample ring buffer.
- feat(mcp): expose `sys://telemetry/trends` and enrich the snapshot resource with rolling CPU/memory/swap statistics, CPU p95, and memory growth rate.
- test(telemetry): cover ring-buffer eviction, rolling statistics, percentile calculation, and memory delta behavior.

## v0.5 — Workspace & Port Diagnostics

- feat(diagnostics): attribute local listening TCP ports to owning PIDs, process names, and command lines with a clear permission fallback.
- feat(workspace): report allowlisted Git status, upstream commit count, and sizes of common build caches without following symlinks.
- feat(diagnostics): add compact summaries for process, port, GPU, and workspace diagnostics.
- test(diagnostics): cover cache sizing, compact output, path validation, and local port lookup.

## v0.6 — Testable Providers & Cross-Platform CI

- refactor(core): route system, disk, process, GPU, port, and sampler telemetry through a shared `TelemetryProvider`.
- test(core): add a deterministic mock provider for stable MCP handler and prompt tests without host telemetry dependencies.
- ci(github-actions): run formatting, Clippy, and tests on Ubuntu and Windows.

## v0.7 — Documentation & Release Polish

- docs(readme): document telemetry trends, port attribution, workspace diagnostics, compact options, and provider architecture.
- docs(readme): add an Actions status badge and refresh the MCP client configuration and CLI guidance.
- docs(changelog): audit versioned release history and use consistent Conventional Commit bullets.

## v0.8 — Claude Code Skill, Responsive Handlers & I/O Diagnostics

- fix(mcp): correct the `port_check` tool description to say it reads local listening sockets (IPv4 and IPv6, any local address) and attributes owners, rather than probing loopback connections.
- feat(mcp): add a `sys://config/allowed-bases` resource and name the allowed bases in `PATH_NOT_ALLOWED` errors so clients can build valid relative paths.
- docs(mcp): add "use when" routing guidance to every tool description and expand the server instructions.
- feat(skill): add the `sys-pulse-diagnostics` Claude Code skill with diagnostic workflows and an error-code recovery reference.
- feat(config): add a project `.mcp.json` driven by `SYS_PULSE_BIN`, `SYS_PULSE_ALLOWED_BASES`, and `SYS_PULSE_SAMPLE_INTERVAL_SECS`.
- test(ci): add `scripts/validate_skill.py`, an end-to-end `scripts/smoke_test.py`, and trigger evals; run both scripts in CI.
- fix(cli): list `--sample-interval-secs`, its range, and `--help` in the help text.
- fix(runtime): run tool, prompt, and resource inspection on Tokio's blocking pool and release the telemetry lock during CPU sampling windows, so slow calls no longer stall other requests or the sampler.
- fix(diagnostics): make compact `top_processes` return the ranked list (pid, name, sort metric) instead of only the single top process.
- feat(diagnostics): add machine-normalized `cpu_percent_of_machine` alongside per-core `cpu_usage_percent` in process results.
- fix(security): mask secret-looking flag values, `NAME=value` secrets, and URL credentials in `port_check` command lines.
- perf(mcp): return only rolling trend statistics in `sys://telemetry/snapshot`, leaving raw samples to `sys://telemetry/trends`.
- feat(diagnostics): list every listening TCP port when `port_check` is called without `ports`, and report each port's bound `local_addresses`.
- feat(diagnostics): add `group_by_name` to `top_processes` to sum same-named processes with a process count and pids.
- feat(diagnostics): add `network_io` and `disk_io` tools that measure per-interface and per-disk throughput over a bounded window.
- feat(workspace): size `.next`, `build`, `__pycache__`, `.gradle`, and `.turbo` by default and accept validated `extra_caches` names.
- feat(mcp): advertise an `outputSchema` for every tool and validate live results against it in the smoke test.
- build(release): publish Windows, Linux, and macOS binaries with SHA-256 checksums from a tag-triggered release workflow that smoke-tests each build.
- ci(github-actions): cache Rust builds, run Clippy on all targets with `--locked`, and keep the OS matrix running when one platform fails.
- build(cargo): declare `rust-version = "1.95"` and package metadata, and check the build on that version in CI.
- docs(readme): document prebuilt-binary installs and Windows GNU toolchain requirements (MinGW `dlltool` and `as`).
- chore(release): bump the crate to 0.8.0 and promote the unreleased changes to v0.8.

## v0.9 — Distribution, Supply Chain & File and Thermal Diagnostics

- chore(license): dual-license the project under MIT OR Apache-2.0 with `LICENSE-MIT`, `LICENSE-APACHE`, and a README license section.
- build(cargo): add crates.io metadata (license, keywords, categories, packaged file list), verified with `cargo publish --dry-run`, and move off the yanked `sha2` 0.11.2 and `pin-project-lite` 0.2.18.
- docs(security): add `SECURITY.md` with the read-only guarantees, scope, and private vulnerability reporting.
- docs(contributing): add `CONTRIBUTING.md` covering ground rules, checks, the tool-change checklist, and commit conventions, plus a pull request template.
- chore(github): add bug report and feature request issue forms that route security reports to private advisories.
- feat(cli): add `--version` / `-V` to print the version and exit without starting the MCP transport.
- build(binstall): add `cargo binstall` metadata pointing at the GitHub Release archives.
- ci(release): fail a release early when the tag does not match the `Cargo.toml` version.
- ci(release): publish to crates.io after the GitHub Release when a `CARGO_REGISTRY_TOKEN` secret is set.
- docs(readme): add a crates.io badge and `cargo install` / `cargo binstall` install instructions.
- feat(plugin): package the repository as a Claude Code plugin and single-plugin marketplace (`/plugin marketplace add latentnull/sys-pulse-mcp`) bundling the server config and skill.
- feat(cli): accept trailing bare paths as allowed directories, so hosts can expand a multi-folder setting without repeating `--allow-dir`.
- ci(release): build a cross-platform `.mcpb` MCP Bundle for Claude Desktop and attach it to each release with a checksum.
- ci(release): add `server.json` and an opt-in MCP Registry publish job (GitHub OIDC, cosign-verified `mcp-publisher`).
- test(manifests): `validate_skill.py` checks that plugin, bundle, and registry manifests match the `Cargo.toml` version and tool list.
- ci(release): add Windows ARM64, Linux ARM64, and Intel macOS release targets; the MCP bundle ships a universal macOS binary.
- ci(release): attach GitHub build provenance attestations to release archives and the MCP bundle (`gh attestation verify`).
- ci(release): allow manual dry runs (`workflow_dispatch`) that build, smoke-test, and package every target without publishing.
- ci(deps): add a `cargo-deny` job checking advisories, licenses, duplicate crates, and sources against `deny.toml`.
- ci(deps): add Dependabot for Cargo and GitHub Actions updates, grouped weekly.
- feat(diagnostics): add `sensors` for hardware temperatures, hottest first, with max and critical thresholds and a normal/hot/critical status (`SENSORS_UNAVAILABLE` when the OS exposes none).
- feat(diagnostics): add `file_locks` to find which processes hold a file or folder open, via the Windows Restart Manager or Linux `/proc` (`FILE_LOCKS_UNSUPPORTED` elsewhere); paths go through the allowed-base check.
- feat(processes): full `top_processes` entries include `parent_pid` and `parent_name` to tie helper processes to their app.
- docs(skill): add "file is in use" and overheating workflows, parent-process hints, new error codes, and trigger evals.
- docs(examples): add `docs/examples.md` walking through port, file-lock, and slow-build sessions.
- chore(release): bump the crate, plugin, bundle, and registry manifests to 0.9.0 and promote the unreleased changes to v0.9.
