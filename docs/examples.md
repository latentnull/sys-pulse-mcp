# Example sessions

These walkthroughs show how Claude uses sys-pulse for common questions: which tools
it calls, in what order, and how it reads the results. Tool output is **illustrative
and abbreviated** (made-up PIDs, sizes, and names), not captured from a real machine.
The order of calls follows the `sys-pulse-diagnostics` skill.

## "npm run dev says port 3000 is already in use"

1. `port_check` with `{"ports": [3000], "compact": true}`:

   ```json
   { "ports": [{ "port": 3000, "listening": true, "owner_pids": [18244] }] }
   ```

2. It is listening, so Claude asks for the owner details without `compact`:

   ```json
   {
     "ports": [{
       "port": 3000,
       "listening": true,
       "local_addresses": ["127.0.0.1"],
       "owners": [{
         "pid": 18244,
         "process_name": "node.exe",
         "command_line": "node node_modules/vite/bin/vite.js --port 3000",
         "attribution_status": "available"
       }]
     }]
   }
   ```

> Port 3000 is held by an older Vite dev server (PID 18244, `node ... vite.js
> --port 3000`), bound to localhost only. Stop that terminal's dev server or end
> PID 18244, then run `npm run dev` again.

## "cargo build can't overwrite target/debug/app.exe"

1. `file_locks` with `{"path": "my-app/target/debug/app.exe"}` (relative to an
   allowed base):

   ```json
   {
     "path": "my-app/target/debug/app.exe",
     "holder_count": 1,
     "holders": [{ "pid": 9120, "name": "app.exe", "kind": "console", "service_name": null }],
     "files_checked": 1,
     "truncated": false
   }
   ```

> The previous build is still running: `app.exe` (PID 9120, a console app) has the
> file open, so the linker cannot replace it. Close that window or end PID 9120 and
> rebuild.

## "My build has been slow for the last few minutes"

1. `system_overview`: CPU at 97%, 2.1 GB of 16 GB memory available.
2. `sys://telemetry/trends`: `cpu_usage_percent.p95` is 96 and memory is flat, so the
   load is sustained, not a spike.
3. `top_processes` with `{"sort": "cpu", "limit": 5, "group_by_name": true, "compact": true}`:

   ```json
   {
     "processes": [
       { "process_count": 14, "name": "rustc", "cpu_percent_of_machine": 71.2 },
       { "process_count": 1, "name": "MsMpEng.exe", "cpu_percent_of_machine": 18.4 }
     ]
   }
   ```

4. Antivirus is high, so Claude checks for thermal throttling with `sensors`
   (`{"compact": true}`):

   ```json
   {
     "sensor_count": 6,
     "hottest": {
       "label": "CPU Package",
       "temperature_celsius": 96.0,
       "critical_celsius": 100.0,
       "status": "hot"
     }
   }
   ```

> Observations: `rustc` (14 processes) uses 71% of the machine, Windows Defender
> another 18%, and the CPU package is at 96 °C, 4 °C below its critical limit.
> Hypothesis: the CPU is thermally throttling while Defender scans the build output.
> Excluding `target/` from real-time scanning and improving airflow are the next
> things to try.
