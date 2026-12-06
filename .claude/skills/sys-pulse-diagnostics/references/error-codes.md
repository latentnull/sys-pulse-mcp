# sys-pulse error codes and recovery

Tool failures come back as a normal tool result with `isError: true` and structured
content `{"error_code": "...", "message": "..."}`. Read `error_code`, not the message
text, to decide what to do. Retry at most once, and only where the table says so.

## Input errors (fix the argument, retry once)

| Code | Tool(s) | Cause | Recovery |
| --- | --- | --- | --- |
| `INVALID_LIMIT` | `top_processes` | `limit` outside 1–100. | Clamp to 1–100 (10 is a good default) and retry. |
| `INVALID_PORTS` | `port_check` | Empty `ports` list or more than 64 ports. | Send 1–64 ports, split larger sets across calls, or omit `ports` to list every listener. |
| `INVALID_WINDOW` | `network_io`, `disk_io` | `window_ms` outside 100–5000. | Use the default (omit it) or a value in range and retry. |
| `INVALID_CACHE_NAME` | `workspace_pulse` | An `extra_caches` entry is not a plain folder name (contains `/`, `\`, `:`, `..`) or more than 16 were given. | Pass top-level folder names only, for example `["out", "coverage"]`. |
| `INVALID_PATH` | `repo_status`, `workspace_pulse`, `file_locks`, `pre_push_check`, `sys://repositories/{path}` | Empty, absolute, or `..`/root-prefixed path. | Convert to a path relative to an allowed base (read `sys://config/allowed-bases`); use `.` for the base itself. |
| `PATH_NOT_ALLOWED` | same as above | Relative path does not resolve to an existing directory (or, for `file_locks`, file or directory) under any allowed base. The message names the base folders. | Read `sys://config/allowed-bases`, recompute the relative path once. If it still fails, tell the user the repo is outside the allowlist and how to add it (`--allow-dir`, or `SYS_PULSE_ALLOWED_BASES` in `.mcp.json`). Do not keep guessing. |

Schema-level mistakes (for example `sort: "disk"` or a port above 65535) are rejected
by the MCP layer as invalid params before the tool runs. Fix the value to match the
tool schema (`sort` is `cpu` or `memory`).

## Environment errors (do not retry; report and continue)

| Code | Tool(s) | Cause | Recovery |
| --- | --- | --- | --- |
| `GPU_TELEMETRY_UNAVAILABLE` | `gpu_telemetry` | No NVIDIA GPU, driver, or NVML library. | Say GPU metrics are unavailable on this machine. Not an error to escalate. |
| `SENSORS_UNAVAILABLE` | `sensors` | The OS exposes no readable temperature sensors (Windows without administrator rights, VMs, some desktops). | Say temperatures are unavailable here and continue with CPU and process checks. |
| `FILE_LOCKS_UNSUPPORTED` | `file_locks` | The platform has no read-only lookup (macOS and other non-Windows, non-Linux systems). | Suggest the user run `lsof <path>` themselves. |
| `GIT_UNAVAILABLE` | repository tools | Git is not on the server process's PATH. | Tell the user to install Git or fix PATH for the MCP server; skip repository checks. |
| `NOT_A_GIT_REPOSITORY` | repository tools | Directory exists under an allowed base but is not a Git working tree. | Report it. Do not walk up to parent folders. |
| `GIT_COMMAND_FAILED` | repository tools | Git exited non-zero; `message` holds Git's stderr. | Quote the stderr. A "dubious ownership" message means the user must add the repo to Git's `safe.directory`; suggest the command, do not run it. |
| `CACHE_INSPECTION_FAILED` | `workspace_pulse` | A cache folder (`target`, `node_modules`, `.venv`, `dist`) could not be read. | Fall back to `repo_status` for branch and dirty state; report that cache sizes are missing. |

## Host inspection errors (report and continue)

| Code | Tool | Recovery |
| --- | --- | --- |
| `SYSTEM_INSPECTION_FAILED` | `system_overview` | Use `sys://telemetry/trends` if it has samples; otherwise report. |
| `PROCESS_INSPECTION_FAILED` | `top_processes` | Report; continue with other tools. |
| `PORT_LOOKUP_FAILED` | `port_check` | The OS socket table could not be read. Suggest the user run an elevated shell or `netstat -ano` themselves. |
| `DISK_INSPECTION_FAILED` | `disk_usage` | Report; continue with other tools. |
| `NETWORK_INSPECTION_FAILED` | `network_io` | Report; fall back to `top_processes` to find likely network users. |
| `DISK_IO_INSPECTION_FAILED` | `disk_io` | Report; `disk_usage` still shows free space. |
| `FILE_LOCKS_INSPECTION_FAILED` | `file_locks` | The Restart Manager (Windows) or `/proc` (Linux) query failed; `message` has the OS error. Report it and suggest Resource Monitor (Windows) or `lsof` (Linux). |

## Non-error signals worth explaining

- `port_check` with `listening: true` but `attribution_available: false`: the OS hid
  the owning process (common for system services or other users' processes on
  Windows and Linux). Say an elevated shell may show it; do not guess the process.
- `workspace_pulse` with `upstream_status: "not_configured"` and
  `unpushed_commit_count: null`: there is no tracking branch, so the count is unknown,
  not zero.
- `repo_status` / `workspace_pulse` with `branch: null`: detached HEAD.
- `sys://telemetry/trends` with `sample_count: 0`: the server just started; there is
  no history yet.
- `port_check` listing with `truncated: true`: more than 256 listeners exist; query
  specific ports for the rest.
- `file_locks` with `holder_count: 0`: nothing holds the path open right now; a
  delete failure is more likely permissions, a read-only flag, or antivirus.
- `file_locks` with `inaccessible_process_count` above 0 (Linux): other users'
  processes could not be inspected; an elevated shell may show more holders.
- `file_locks` with `truncated: true`: the folder has more than 1024 files (Windows)
  or more than 100 holders were found; narrow the path.
- `sensors` `status: "hot"` means within 10 °C of the critical threshold (or at least
  90 °C when no threshold is reported); `"critical"` means at or above it.
- `network_io` / `disk_io` rates of 0 on an otherwise busy machine: some virtual
  disks and interfaces report no counters (common on Windows partitions sharing a
  physical disk); say the counter is unavailable rather than "idle".

## Resource read errors

Reading `sys://repositories/{path}` with a bad path returns an MCP "resource not
found" error whose `data.error_code` is one of the repository codes above. Recover the
same way. An unknown `sys://` URI means a typo; the valid URIs are
`sys://telemetry/snapshot`, `sys://telemetry/trends`, `sys://config/allowed-bases`,
and `sys://repositories/{path}`.
