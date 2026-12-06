---
name: sys-pulse-diagnostics
description: Diagnose the local machine and local Git repos with the read-only sys-pulse MCP server (CPU, memory, swap, disk space and disk I/O, network throughput, temperatures, processes, listening ports, file locks, NVIDIA GPU, repo and build-cache status). Use when the user asks why their computer, build, or app is slow, hanging, or overheating, what is eating CPU, RAM, disk, network, or VRAM, what process is using or holding a port (for example "port 3000 already in use") or which ports are open, which process has a file or folder open ("file is in use", "cannot delete"), how much space build caches like target or node_modules take, or whether a repo is clean and ready to push. Do not use for remote hosts or URLs, cloud or container metrics, killing or changing processes, freeing disk space, or running git commands that modify a repo; these tools only observe.
---

# sys-pulse diagnostics

The `sys-pulse` MCP server gives read-only observations of this machine. This skill covers
**which tool to call, in what order, and how to read the result**. The tool schemas
themselves come from the server; do not restate them to the user.

## Ground rules

- **Observe, never act.** Every tool is read-only. If the fix is "kill PID 4312" or
  "delete `target/`", recommend it and let the user decide; do not run it via shell
  unless they ask.
- **Start compact.** Pass `"compact": true` to `top_processes`, `port_check`,
  `gpu_telemetry`, `workspace_pulse`, `network_io`, `disk_io`, and `sensors` first. Re-call without it only when you need
  the omitted detail (both CPU figures, command lines, per-cache sizes, VRAM numbers).
- **One snapshot is not a trend.** A single CPU reading can be a spike. For "it has been
  slow for a while", read the `sys://telemetry/trends` resource and look at `summary`
  (`cpu_usage_percent.p95`, `memory_used_bytes.delta_mb_per_minute`), not the raw
  `samples` array. The buffer only covers about the last 5 minutes and is empty right
  after the server starts (`sample_count: 0`); say so rather than inferring.
- **Units.** Sizes are bytes; convert to MB/GB for the user. Quote
  `cpu_percent_of_machine` (0–100 across all cores) for processes; their
  `cpu_usage_percent` is per core and can exceed 100. `system_overview` CPU is already
  machine-wide.
- **Masked command lines.** `port_check` replaces secret-looking values (tokens,
  passwords, URL credentials) with `***`. Never try to recover them.
- **Separate observation from hypothesis** in the answer: "Chrome is using 6.1 GB"
  is an observation; "a tab is leaking memory" is a hypothesis.

## Repository paths

`repo_status`, `workspace_pulse`, `file_locks`, the `pre_push_check` prompt, and the
`sys://repositories/{path}` resource take a path **relative to an allowed base
directory** configured on the server (`--allow-dir` / `SYS_PULSE_ALLOWED_BASES`).

1. If you don't already know the bases, read the `sys://config/allowed-bases`
   resource. It lists their full paths.
2. Compute the repo's path relative to the base that contains it, using `/` or the
   platform separator. Use `"."` when the repo is the base itself.
3. Never pass an absolute path or `..`; it fails with `INVALID_PATH`.
4. On `PATH_NOT_ALLOWED`, re-check against the base list once, then stop. Tell the
   user the repo is outside the allowed directories and how to add it
   (`SYS_PULSE_ALLOWED_BASES` or `--allow-dir` in `.mcp.json`).

## Workflows

### "My computer / build / app is slow"

1. `system_overview` for current CPU and available memory.
2. Read `sys://telemetry/trends` to check if load is sustained (high p95) or memory is
   growing (positive `delta_mb_per_minute`).
3. `top_processes` with `sort: "cpu"` or `sort: "memory"`, whichever step 1–2 pointed
   to, with `limit` 5–10 and `compact: true`. Add `group_by_name: true` when one app
   runs many processes (browsers, Electron apps, language servers) so its total shows.
4. If CPU and memory look fine, check I/O: `disk_io` (builds, installs, indexing,
   swapping) and `network_io` (downloads, sync clients). Both block for `window_ms`
   (default 1000). `disk_usage` covers low free space.
5. Only if the workload is GPU-bound (ML training, games, rendering): `gpu_telemetry`.
6. If load is high but throughput is low, or a laptop slows down after a few minutes
   of work, `sensors` (compact) checks for thermal throttling: `status: "hot"` or
   `"critical"` on a CPU sensor is the signal.
7. To see which app a busy helper belongs to (for example many `node` or `python`
   processes), call `top_processes` without `compact`; each entry has `parent_pid`
   and `parent_name`.
8. Report the top two or three suspects with numbers, plus the next check the user can
   run. The `diagnose_bottleneck` prompt packages this same flow if the client
   surfaces prompts.

### "Port N is already in use" / "what is running on N"

1. `port_check` with the port(s) (1–64 per call), compact.
2. If `listening` is true, call again without `compact` to get `process_name` and
   `command_line` for the owner PID.
3. If `attribution_available` is false while `listening` is true, the OS hid the
   owner; tell the user an elevated shell may be needed. Do not guess the process.
4. `local_addresses` shows exposure: `127.0.0.1`/`::1` is local only, `0.0.0.0`/`::`
   accepts connections from the network.
5. For "what ports are open?", call `port_check` with no `ports` (compact) to list every
   listener; `truncated: true` means more than 256 were found.
6. This only sees local listening sockets. For "is example.com:443 reachable", say
   this server can't check remote hosts.

### "Is my repo ready to push?"

1. `workspace_pulse` (compact) for branch, `dirty_file_count`,
   `unpushed_commit_count`, and `upstream_status`.
2. `upstream_status: "not_configured"` means there is no tracking branch, so the
   unpushed count is unknown, not zero.
3. Flag: uncommitted files, a detached HEAD (`branch` is null), zero unpushed
   commits (nothing to push), or a very large cache total if they are about to zip
   or copy the folder.
4. The `pre_push_check` prompt gives the same review as a template.

### "What is taking up disk space?"

1. `disk_usage` for free space per mount.
2. For a project, `workspace_pulse` without `compact` sizes the top-level `target`,
   `node_modules`, `.venv`, `dist`, `.next`, `build`, `__pycache__`, `.gradle`, and
   `.turbo` folders. Pass `extra_caches` (plain folder names, for example
   `["out", "coverage"]`) for others. It does not scan the whole drive, so don't
   present it as a full breakdown.

### "File is in use" / "cannot delete or overwrite"

1. `file_locks` with the file or folder path relative to an allowed base (same rules
   as repository paths). A folder checks the files beneath it (up to 1024 on Windows).
2. Each holder has `pid`, `name`, and `kind`. On Linux, `working_directory` means a
   shell or tool is sitting inside the folder, which blocks deleting it.
3. `holder_count: 0` means nothing holds it open right now; the problem is more likely
   permissions, a read-only attribute, or antivirus scanning.
4. On Linux, `inaccessible_process_count` above 0 means other users' processes were
   not visible; say an elevated shell could show more.
5. Recommend closing the app or ending the PID; never do it yourself.
6. `FILE_LOCKS_UNSUPPORTED` (macOS): suggest `lsof <path>` for the user to run.

### "Is it overheating?"

`sensors` (compact first) lists temperatures hottest first with a `status`. Quote the
hottest reading and its critical threshold. `SENSORS_UNAVAILABLE` is common on
Windows without administrator rights and in VMs; say so and do not retry.

### GPU questions

`gpu_telemetry` needs an NVIDIA GPU with drivers. On `GPU_TELEMETRY_UNAVAILABLE`,
tell the user GPU metrics aren't available here (no NVIDIA GPU or driver/NVML
missing) and do not retry.

## When a tool returns an error

Tool errors come back as structured results with `error_code` and `message`. Quick
rules:

- `INVALID_*` or `PATH_NOT_ALLOWED`: fix the argument and retry **once**.
- `GPU_TELEMETRY_UNAVAILABLE`, `SENSORS_UNAVAILABLE`, `FILE_LOCKS_UNSUPPORTED`,
  `GIT_UNAVAILABLE`, `NOT_A_GIT_REPOSITORY`: don't retry;
  tell the user what's missing.
- Any `*_FAILED`: report the message and carry on with the other tools.

For the full catalog (causes, per-code recovery, and non-error signals such as
`attribution_available: false` or `upstream_status: "not_configured"`), read
[references/error-codes.md](references/error-codes.md).

A failed tool should not end the investigation; answer with what the other tools
showed and say which piece is missing.
