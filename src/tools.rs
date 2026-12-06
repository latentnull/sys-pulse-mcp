use std::{
    collections::BTreeMap,
    env, fs,
    path::{Component, Path, PathBuf},
    process::{Command, Output},
    sync::{Arc, RwLock},
    time::Duration,
};

use rmcp::{
    ServerHandler,
    handler::server::{router::prompt::PromptRouter, tool::ToolRouter, wrapper::Parameters},
    model::{
        CallToolResult, ErrorData, GetPromptResult, Implementation, ListResourceTemplatesResult,
        ListResourcesResult, PromptMessage, ReadResourceRequestParams, ReadResourceResponse,
        ReadResourceResult, Resource, ResourceContents, ResourceTemplate, Role, ServerCapabilities,
        ServerConfig,
    },
    prompt, prompt_handler, prompt_router, tool, tool_handler, tool_router,
};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    file_locks, schemas,
    telemetry::{ProcessSort, SampleHistory, TelemetryProvider, rank_processes},
};

const ALLOWED_BASES_ENV: &str = "SYS_PULSE_ALLOWED_BASES";
const DEFAULT_PROCESS_LIMIT: usize = 10;
const MAX_PROCESS_LIMIT: usize = 100;
const MAX_PORTS_PER_REQUEST: usize = 64;
/// Upper bound on ports returned when listing every listener.
const MAX_LISTED_PORTS: usize = 256;
const DEFAULT_IO_WINDOW_MS: u64 = 1_000;
const MIN_IO_WINDOW_MS: u64 = 100;
const MAX_IO_WINDOW_MS: u64 = 5_000;
const MAX_EXTRA_CACHES: usize = 16;
const DEFAULT_WORKSPACE_CACHES: [&str; 9] = [
    "target",
    "node_modules",
    ".venv",
    "dist",
    ".next",
    "build",
    "__pycache__",
    ".gradle",
    ".turbo",
];
const ALLOWED_BASES_URI: &str = "sys://config/allowed-bases";

/// Empty input for the system overview tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SystemOverviewInput {}

/// Empty input for the mounted disk usage tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct DiskUsageInput {}

/// Input for looking up a Git repository beneath an allowed base directory.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct RepoStatusInput {
    /// Path to a repository, relative to one of the configured allowed base directories.
    pub path: String,
}

/// Arguments for the bottleneck diagnosis prompt.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct DiagnoseBottleneckArguments {
    /// Describe the system symptom or workload to investigate.
    pub symptom: String,
    /// Optional workload details such as workload type or when it occurs.
    pub workload: Option<String>,
}

/// Arguments for the pre-push review prompt.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct PrePushCheckArguments {
    /// Repository path relative to an allowed base directory.
    pub path: String,
}

/// Input for listing the busiest processes.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct TopProcessesInput {
    /// Maximum number of processes to return, from 1 to 100. Defaults to 10.
    pub limit: Option<usize>,
    /// Sort by `cpu` or `memory`. Defaults to `cpu`.
    pub sort: Option<ProcessSort>,
    /// Return the ranked list with only pid (or process_count), name, and the sort metric.
    pub compact: Option<bool>,
    /// Sum processes that share an executable name (for example 30 browser processes)
    /// into one entry with process_count and up to 10 pids.
    pub group_by_name: Option<bool>,
}

/// Input for checking local TCP listening ports.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct PortCheckInput {
    /// TCP ports to check (1 to 64). Omit to list every listening TCP port.
    pub ports: Option<Vec<u16>>,
    /// Return only port states and owner PIDs, omitting process command lines.
    pub compact: Option<bool>,
}

/// Input for GPU telemetry.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct GpuTelemetryInput {
    /// Return a token-efficient summary with just per-device utilization.
    pub compact: Option<bool>,
}

/// Input for a repository and build-cache workspace summary.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct WorkspacePulseInput {
    /// Repository path relative to an allowed base directory.
    pub path: String,
    /// Return cache totals rather than per-cache directory details.
    pub compact: Option<bool>,
    /// Extra top-level folder names to size in addition to the defaults (target,
    /// node_modules, .venv, dist, .next, build, __pycache__, .gradle, .turbo). Plain
    /// names only, at most 16.
    pub extra_caches: Option<Vec<String>>,
}

/// Input for measuring network throughput.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct NetworkIoInput {
    /// Measurement window in milliseconds, 100 to 5000. Defaults to 1000.
    pub window_ms: Option<u64>,
    /// Include interfaces that have never sent or received traffic.
    pub include_idle: Option<bool>,
    /// Return only machine-wide totals and the active interface count.
    pub compact: Option<bool>,
}

/// Input for measuring disk read/write throughput.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct DiskIoInput {
    /// Measurement window in milliseconds, 100 to 5000. Defaults to 1000.
    pub window_ms: Option<u64>,
    /// Return only machine-wide read and write totals.
    pub compact: Option<bool>,
}

/// Input for reading hardware temperature sensors.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct SensorsInput {
    /// Return only the sensor count and the hottest reading.
    pub compact: Option<bool>,
}

/// Input for finding processes that hold a file or folder open.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct FileLocksInput {
    /// File or folder relative to an allowed base, for example "my-app/target/release/app.exe".
    pub path: String,
}

/// Read-only system inspection tools exposed over MCP.
#[derive(Clone)]
pub struct SysPulseServer {
    tool_router: ToolRouter<Self>,
    prompt_router: PromptRouter<Self>,
    allowed_bases: Vec<PathBuf>,
    sample_history: Arc<RwLock<SampleHistory>>,
    provider: Arc<dyn TelemetryProvider>,
}

impl SysPulseServer {
    pub fn with_provider(provider: Arc<dyn TelemetryProvider>) -> Result<Self, String> {
        let configured = match env::var_os(ALLOWED_BASES_ENV) {
            Some(value) => env::split_paths(&value).collect(),
            None => vec![
                env::current_dir()
                    .map_err(|error| format!("Could not determine current directory: {error}"))?,
            ],
        };
        Self::with_allowed_bases_and_provider(configured, provider)
    }

    pub fn with_allowed_bases_and_provider(
        allowed_bases: Vec<PathBuf>,
        provider: Arc<dyn TelemetryProvider>,
    ) -> Result<Self, String> {
        if allowed_bases.is_empty() {
            return Err("At least one allowed base directory must be configured.".to_owned());
        }
        let allowed_bases = allowed_bases
            .into_iter()
            .map(|base| {
                let canonical = fs::canonicalize(&base)
                    .map_err(|error| format!("Could not resolve allow directory: {error}"))?;
                if !canonical.is_dir() {
                    return Err(format!(
                        "Allow directory is not a directory: {}",
                        canonical.display()
                    ));
                }
                Ok(canonical)
            })
            .collect::<Result<Vec<_>, String>>()?;

        Ok(Self {
            tool_router: Self::tool_router(),
            prompt_router: Self::prompt_router(),
            allowed_bases,
            sample_history: Arc::new(RwLock::new(SampleHistory::default())),
            provider,
        })
    }

    pub fn with_sample_history(mut self, history: Arc<RwLock<SampleHistory>>) -> Self {
        self.sample_history = history;
        self
    }

    #[cfg(test)]
    fn with_mock_provider(allowed_bases: Vec<PathBuf>) -> Result<Self, String> {
        Self::with_allowed_bases_and_provider(
            allowed_bases,
            Arc::new(crate::telemetry::MockTelemetryProvider::default()),
        )
    }
}

#[tool_router]
impl SysPulseServer {
    /// Report CPU, memory, operating system, and uptime details.
    #[tool(
        description = "Return a single current reading of CPU count and usage, total and available RAM, OS details, host name, and uptime. Use as the first check for slowness or memory pressure; for sustained load read the sys://telemetry/trends resource instead of calling this repeatedly.",
        annotations(read_only_hint = true, destructive_hint = false),
        output_schema = schemas::system_overview()
    )]
    async fn system_overview(
        &self,
        Parameters(_input): Parameters<SystemOverviewInput>,
    ) -> CallToolResult {
        let provider = Arc::clone(&self.provider);
        match run_blocking(move || provider.system_overview()).await {
            Ok(data) => CallToolResult::structured(data),
            Err(message) => CallToolResult::structured_error(json!({
                "error_code": "SYSTEM_INSPECTION_FAILED",
                "message": message,
            })),
        }
    }

    /// List top processes, sorted by CPU or resident memory.
    #[tool(
        description = "List the busiest local processes sorted by `cpu` (default) or `memory`, limit 1 to 100 (default 10). Use to find what is consuming CPU or RAM. Each entry has cpu_usage_percent (percent of one core, can exceed 100) and cpu_percent_of_machine (0 to 100 across all cores). group_by_name=true sums processes sharing a name (browsers, language servers). compact=true keeps the ranked list with only pid or process_count, name, and the sort metric.",
        annotations(read_only_hint = true, destructive_hint = false),
        output_schema = schemas::top_processes()
    )]
    async fn top_processes(
        &self,
        Parameters(input): Parameters<TopProcessesInput>,
    ) -> CallToolResult {
        let limit = input.limit.unwrap_or(DEFAULT_PROCESS_LIMIT);
        if !(1..=MAX_PROCESS_LIMIT).contains(&limit) {
            return CallToolResult::structured_error(json!({
                "error_code": "INVALID_LIMIT",
                "message": format!("limit must be between 1 and {MAX_PROCESS_LIMIT}."),
            }));
        }

        let sort = input.sort.unwrap_or_default();
        let group_by_name = input.group_by_name.unwrap_or(false);
        let provider = Arc::clone(&self.provider);
        match run_blocking(move || provider.processes()).await {
            Ok(snapshot) => {
                let result = json!({
                    "sort": sort,
                    "group_by_name": group_by_name,
                    "logical_cpus": snapshot.logical_cpus,
                    "processes": rank_processes(&snapshot, limit, sort, group_by_name),
                });
                CallToolResult::structured(if input.compact.unwrap_or(false) {
                    compact_process_result(&result)
                } else {
                    result
                })
            }
            Err(message) => CallToolResult::structured_error(json!({
                "error_code": "PROCESS_INSPECTION_FAILED",
                "message": message,
            })),
        }
    }

    /// Report which local processes own listening TCP sockets on the requested ports.
    #[tool(
        description = "Find which local process (PID, name, command line) is listening on each requested TCP port, for IPv4 and IPv6 on any local address, with the bound local_addresses (127.0.0.1 = local only, 0.0.0.0 or :: = all interfaces). Omit ports to list every listening port (up to 256). Use for 'port already in use', 'what is running on port N', or 'what ports are open'. Reads the OS socket table only; it never opens connections and cannot check remote hosts. Owner details may require elevated permissions. Secret-looking values in command lines are masked.",
        annotations(read_only_hint = true, destructive_hint = false),
        output_schema = schemas::port_check()
    )]
    async fn port_check(&self, Parameters(input): Parameters<PortCheckInput>) -> CallToolResult {
        if let Some(ports) = &input.ports
            && (ports.is_empty() || ports.len() > MAX_PORTS_PER_REQUEST)
        {
            return CallToolResult::structured_error(json!({
                "error_code": "INVALID_PORTS",
                "message": format!(
                    "Provide 1 to {MAX_PORTS_PER_REQUEST} TCP ports, or omit ports to list every listener."
                ),
            }));
        }
        let provider = Arc::clone(&self.provider);
        let list_all = input.ports.is_none();
        let requested = input.ports;
        match run_blocking(move || provider.port_owners(requested.as_deref())).await {
            Ok(mut ports) => {
                let mut result = json!({});
                if list_all {
                    result["listening_port_count"] = json!(ports.len());
                    result["truncated"] = json!(ports.len() > MAX_LISTED_PORTS);
                    ports.truncate(MAX_LISTED_PORTS);
                }
                result["ports"] = json!(ports);
                CallToolResult::structured(if input.compact.unwrap_or(false) {
                    compact_port_result(&result)
                } else {
                    result
                })
            }
            Err(message) => CallToolResult::structured_error(json!({
                "error_code": "PORT_LOOKUP_FAILED",
                "message": message,
            })),
        }
    }

    /// Return NVIDIA GPU metrics when NVML and a compatible device are available.
    #[tool(
        description = "Return NVIDIA GPU name, VRAM usage, temperature, and utilization via NVML. Use only for GPU-bound workloads (ML training, rendering, games) or VRAM questions. Returns GPU_TELEMETRY_UNAVAILABLE on machines without an NVIDIA GPU or driver; do not retry.",
        annotations(read_only_hint = true, destructive_hint = false),
        output_schema = schemas::gpu_telemetry()
    )]
    async fn gpu_telemetry(
        &self,
        Parameters(input): Parameters<GpuTelemetryInput>,
    ) -> CallToolResult {
        let compact = input.compact.unwrap_or(false);
        let provider = Arc::clone(&self.provider);
        match run_blocking(move || provider.gpu_telemetry()).await {
            Ok(gpus) => {
                let result = json!({ "gpus": gpus });
                CallToolResult::structured(if compact {
                    compact_gpu_result(&result)
                } else {
                    result
                })
            }
            Err(message) => gpu_unavailable_result(message),
        }
    }

    /// Summarize repository status and common build-cache disk usage.
    #[tool(
        description = "Report Git branch, dirty-file count, commits ahead of the upstream, and sizes of top-level build-cache folders (target, node_modules, .venv, dist, .next, build, __pycache__, .gradle, .turbo, plus any extra_caches names) for a repository beneath an allowed base. Use for 'ready to push?' or 'how big are my build caches'. Slower than repo_status because it walks cache folders; prefer compact=true. path is relative to an allowed base (see sys://config/allowed-bases).",
        annotations(read_only_hint = true, destructive_hint = false),
        output_schema = schemas::workspace_pulse()
    )]
    async fn workspace_pulse(
        &self,
        Parameters(input): Parameters<WorkspacePulseInput>,
    ) -> CallToolResult {
        let caches = match cache_names(input.extra_caches.as_deref()) {
            Ok(caches) => caches,
            Err(error) => {
                return CallToolResult::structured_error(json!({
                    "error_code": error.code,
                    "message": error.message,
                }));
            }
        };
        let bases = self.allowed_bases.clone();
        let compact = input.compact.unwrap_or(false);
        match run_repo_task(move || workspace_pulse_data(&input.path, &bases, compact, &caches))
            .await
        {
            Ok(result) => CallToolResult::structured(result),
            Err(error) => CallToolResult::structured_error(json!({
                "error_code": error.code,
                "message": error.message,
            })),
        }
    }

    /// List mounted disks and their capacity.
    #[tool(
        description = "List mounted disks and partitions with filesystem, mount point, total bytes, and available bytes. Use for low-disk-space questions or slow installs and saves.",
        annotations(read_only_hint = true, destructive_hint = false),
        output_schema = schemas::disk_usage()
    )]
    async fn disk_usage(&self, Parameters(_input): Parameters<DiskUsageInput>) -> CallToolResult {
        let provider = Arc::clone(&self.provider);
        match run_blocking(move || provider.disk_usage()).await {
            Ok(disks) => CallToolResult::structured(disks),
            Err(error) => CallToolResult::structured_error(json!({
                "error_code": "DISK_INSPECTION_FAILED",
                "message": error,
            })),
        }
    }

    /// Return the current branch, dirty-file count, and latest commit for a repository.
    #[tool(
        description = "Return the current branch, dirty-file count, and latest commit for a Git repository beneath an allowed base. Fast; use when only branch and working-tree state matter (use workspace_pulse for unpushed commits and cache sizes). path is relative to an allowed base (see sys://config/allowed-bases), or \".\" for the base itself; absolute paths and .. are rejected.",
        annotations(read_only_hint = true, destructive_hint = false),
        output_schema = schemas::repo_status()
    )]
    async fn repo_status(&self, Parameters(input): Parameters<RepoStatusInput>) -> CallToolResult {
        let bases = self.allowed_bases.clone();
        match run_repo_task(move || inspect_repo(&input.path, &bases)).await {
            Ok(status) => CallToolResult::structured(status),
            Err(error) => CallToolResult::structured_error(json!({
                "error_code": error.code,
                "message": error.message,
            })),
        }
    }

    /// Measure per-interface network throughput over a short window.
    #[tool(
        description = "Measure network throughput per interface over a short window (default 1000 ms, 100 to 5000): bytes per second received and transmitted, plus totals since boot. Use when slowness may be network-bound (downloads, sync clients, a chatty process) or to check whether anything is using the network. Idle interfaces are hidden unless include_idle=true; compact=true returns only machine-wide totals. Blocks for the window length.",
        annotations(read_only_hint = true, destructive_hint = false),
        output_schema = schemas::network_io()
    )]
    async fn network_io(&self, Parameters(input): Parameters<NetworkIoInput>) -> CallToolResult {
        let window = match io_window(input.window_ms) {
            Ok(window) => window,
            Err(result) => return result,
        };
        let provider = Arc::clone(&self.provider);
        match run_blocking(move || provider.network_io(window)).await {
            Ok(interfaces) => CallToolResult::structured(network_io_result(
                interfaces,
                window,
                input.include_idle.unwrap_or(false),
                input.compact.unwrap_or(false),
            )),
            Err(message) => CallToolResult::structured_error(json!({
                "error_code": "NETWORK_INSPECTION_FAILED",
                "message": message,
            })),
        }
    }

    /// Measure per-disk read and write throughput over a short window.
    #[tool(
        description = "Measure disk read and write throughput per mounted disk over a short window (default 1000 ms, 100 to 5000), plus totals since boot. Use when slowness may be disk-bound (builds, installs, indexing, swapping) after system_overview shows CPU and memory are not the cause. compact=true returns only machine-wide totals. Blocks for the window length.",
        annotations(read_only_hint = true, destructive_hint = false),
        output_schema = schemas::disk_io()
    )]
    async fn disk_io(&self, Parameters(input): Parameters<DiskIoInput>) -> CallToolResult {
        let window = match io_window(input.window_ms) {
            Ok(window) => window,
            Err(result) => return result,
        };
        let provider = Arc::clone(&self.provider);
        match run_blocking(move || provider.disk_io(window)).await {
            Ok(disks) => CallToolResult::structured(disk_io_result(
                disks,
                window,
                input.compact.unwrap_or(false),
            )),
            Err(message) => CallToolResult::structured_error(json!({
                "error_code": "DISK_IO_INSPECTION_FAILED",
                "message": message,
            })),
        }
    }

    /// Read hardware temperature sensors with thresholds and a status.
    #[tool(
        description = "Read hardware temperature sensors (CPU package and cores, NVMe drives, chipset, and others the OS exposes), hottest first, with each sensor's maximum and critical thresholds and a status of normal, hot, or critical. Use when a machine is slow under sustained load and thermal throttling is possible, or for 'is my laptop overheating'. Returns SENSORS_UNAVAILABLE when the OS exposes no readable sensors (common on Windows without administrator rights and in VMs); do not retry. compact=true returns only the count and hottest reading.",
        annotations(read_only_hint = true, destructive_hint = false),
        output_schema = schemas::sensors()
    )]
    async fn sensors(&self, Parameters(input): Parameters<SensorsInput>) -> CallToolResult {
        let provider = Arc::clone(&self.provider);
        match run_blocking(move || provider.sensors()).await {
            Ok(readings) if readings.is_empty() => CallToolResult::structured_error(json!({
                "error_code": "SENSORS_UNAVAILABLE",
                "message": "The operating system exposes no readable temperature sensors. \
                            On Windows this usually needs administrator rights; virtual \
                            machines rarely expose sensors. Do not retry.",
            })),
            Ok(readings) => {
                CallToolResult::structured(sensors_result(readings, input.compact.unwrap_or(false)))
            }
            Err(message) => CallToolResult::structured_error(json!({
                "error_code": "SENSORS_UNAVAILABLE",
                "message": message,
            })),
        }
    }

    /// Find processes that hold a file, or files beneath a folder, open.
    #[tool(
        description = "Find which local processes hold a file, or files beneath a folder, open: PID, name, and kind (open_file, working_directory, or a Windows application type such as main_window, console, or service). Use for 'file is in use', 'cannot delete or overwrite', 'the build cannot replace the .exe', or 'what is locking this folder'. path is relative to an allowed base (see sys://config/allowed-bases). Folders are checked up to 1024 files on Windows. Works on Windows (Restart Manager) and Linux (/proc; other users' processes need elevated permissions); returns FILE_LOCKS_UNSUPPORTED elsewhere. Only reports; never closes handles or stops processes.",
        annotations(read_only_hint = true, destructive_hint = false),
        output_schema = schemas::file_locks()
    )]
    async fn file_locks(&self, Parameters(input): Parameters<FileLocksInput>) -> CallToolResult {
        let bases = self.allowed_bases.clone();
        let target = match resolve_allowed_path(&input.path, &bases, false) {
            Ok(target) => target,
            Err(error) => {
                return CallToolResult::structured_error(json!({
                    "error_code": error.code,
                    "message": error.message,
                }));
            }
        };
        let provider = Arc::clone(&self.provider);
        match run_blocking(move || provider.file_holders(&target)).await {
            Ok(report) => CallToolResult::structured(file_locks_result(&input.path, report)),
            Err(message) if message == file_locks::UNSUPPORTED_MESSAGE => {
                CallToolResult::structured_error(json!({
                    "error_code": "FILE_LOCKS_UNSUPPORTED",
                    "message": message,
                }))
            }
            Err(message) => CallToolResult::structured_error(json!({
                "error_code": "FILE_LOCKS_INSPECTION_FAILED",
                "message": message,
            })),
        }
    }
}

#[prompt_router]
impl SysPulseServer {
    /// Guide a focused diagnosis using live system telemetry.
    #[prompt(
        description = "Create a structured diagnostic workflow for investigating a system bottleneck."
    )]
    async fn diagnose_bottleneck(
        &self,
        Parameters(arguments): Parameters<DiagnoseBottleneckArguments>,
    ) -> GetPromptResult {
        let provider = Arc::clone(&self.provider);
        let telemetry = run_blocking(move || provider.system_overview())
            .await
            .map(|data| serde_json::to_string_pretty(&data).unwrap_or_else(|_| "{}".to_owned()))
            .unwrap_or_else(|error| format!("Telemetry unavailable: {error}"));
        let workload = arguments
            .workload
            .map(|value| format!("\nWorkload details: {value}"))
            .unwrap_or_default();
        GetPromptResult::new(vec![PromptMessage::new_text(
            Role::User,
            format!(
                "Diagnose this system symptom: {}\n\
                 Distinguish CPU, memory, disk, and workload causes. Separate observations \
                 from hypotheses, suggest safe read-only checks, and ask for missing evidence \
                 rather than assuming a cause.{workload}\n\n\
                 Current telemetry snapshot:\n{telemetry}",
                arguments.symptom
            ),
        )])
        .with_description("A telemetry-grounded, read-only bottleneck investigation.")
    }

    /// Prepare a structured pre-push review of an allowlisted Git repository.
    #[prompt(
        description = "Review the current status of an allowlisted Git repository before pushing."
    )]
    async fn pre_push_check(
        &self,
        Parameters(arguments): Parameters<PrePushCheckArguments>,
    ) -> GetPromptResult {
        let bases = self.allowed_bases.clone();
        let status = run_repo_task(move || inspect_repo(&arguments.path, &bases))
            .await
            .map(|value| serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_owned()))
            .unwrap_or_else(|error| {
                format!(
                    "Repository status unavailable ({}): {}",
                    error.code, error.message
                )
            });
        GetPromptResult::new(vec![PromptMessage::new_text(
            Role::User,
            format!(
                "Review this repository before a push. Check the branch, working-tree changes, \
                 and latest commit; identify any obvious release or verification follow-ups. \
                 Do not run commands or modify files. Report findings and suggested checks.\n\n\
                 Repository status:\n{status}"
            ),
        )])
        .with_description("A read-only pre-push repository review.")
    }
}

#[tool_handler(router = self.tool_router)]
#[prompt_handler(router = self.prompt_router)]
impl ServerHandler for SysPulseServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_prompts()
                .enable_resources()
                .build(),
        )
        .with_server_info(Implementation::new(
            "sys-pulse-mcp",
            env!("CARGO_PKG_VERSION"),
        ))
        .with_instructions(
            "Read-only local diagnostics: CPU, memory, disk, process, listening-port, \
             temperature, and NVIDIA GPU telemetry, file-lock owners, plus allowlisted Git \
             repository status. Nothing here modifies the system or contacts remote hosts. \
             Repository tools and file_locks take a path relative to an allowed base; read \
             sys://config/allowed-bases if unsure, and use \".\" for a base \
             that is itself the repository. For sustained slowness read sys://telemetry/trends \
             rather than sampling system_overview repeatedly; use network_io and disk_io when \
             slowness may be I/O-bound and sensors when it may be thermal; use file_locks for \
             'file in use' errors. Prefer compact=true on top_processes, port_check, \
             gpu_telemetry, workspace_pulse, network_io, disk_io, and sensors.",
        )
    }

    async fn list_resources(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ListResourcesResult, ErrorData> {
        Ok(ListResourcesResult::with_all_items(vec![
            Resource::new("sys://telemetry/snapshot", "System telemetry snapshot")
                .with_description(
                    "A fresh CPU, memory, OS, and uptime snapshot with rolling trend statistics \
                     (no raw samples; read sys://telemetry/trends for those).",
                )
                .with_mime_type("application/json"),
            Resource::new("sys://telemetry/trends", "Telemetry trends")
                .with_description(
                    "Bounded recent CPU, memory, and swap samples with rolling statistics.",
                )
                .with_mime_type("application/json"),
            Resource::new(ALLOWED_BASES_URI, "Allowed repository bases")
                .with_description(
                    "Directories that repository paths are resolved against. Read this before \
                     calling repo_status, workspace_pulse, or pre_push_check with an unknown path.",
                )
                .with_mime_type("application/json"),
        ]))
    }

    async fn list_resource_templates(
        &self,
        _request: Option<rmcp::model::PaginatedRequestParams>,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ListResourceTemplatesResult, ErrorData> {
        Ok(ListResourceTemplatesResult::with_all_items(vec![
            ResourceTemplate::new("sys://repositories/{path}", "Allowlisted repository status")
                .with_description(
                    "Read-only Git status for a repository beneath SYS_PULSE_ALLOWED_BASES.",
                )
                .with_mime_type("application/json"),
        ]))
    }

    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: rmcp::service::RequestContext<rmcp::RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let contents = if request.uri == "sys://telemetry/snapshot" {
            let provider = Arc::clone(&self.provider);
            let mut snapshot = run_blocking(move || provider.system_overview())
                .await
                .map_err(|error| {
                    ErrorData::internal_error(format!("Could not collect telemetry: {error}"), None)
                })?;
            let trends = self.sample_history.read().map_err(|error| {
                ErrorData::internal_error(
                    format!("Could not read telemetry history: {error}"),
                    None,
                )
            })?;
            if let Some(snapshot) = snapshot.as_object_mut() {
                snapshot.insert("trends".to_owned(), trends.trends_summary());
            }
            let text = serde_json::to_string_pretty(&snapshot).map_err(|error| {
                ErrorData::internal_error(format!("Could not serialize telemetry: {error}"), None)
            })?;
            ResourceContents::text(text, request.uri)
        } else if request.uri == "sys://telemetry/trends" {
            let trends = self.sample_history.read().map_err(|error| {
                ErrorData::internal_error(
                    format!("Could not read telemetry history: {error}"),
                    None,
                )
            })?;
            let text = serde_json::to_string_pretty(&trends.trends()).map_err(|error| {
                ErrorData::internal_error(format!("Could not serialize trends: {error}"), None)
            })?;
            ResourceContents::text(text, request.uri)
        } else if request.uri == ALLOWED_BASES_URI {
            let bases = allowed_bases_data(&self.allowed_bases);
            let text = serde_json::to_string_pretty(&bases).map_err(|error| {
                ErrorData::internal_error(
                    format!("Could not serialize allowed bases: {error}"),
                    None,
                )
            })?;
            ResourceContents::text(text, request.uri)
        } else if let Some(path) = request.uri.strip_prefix("sys://repositories/") {
            let path = path.to_owned();
            let bases = self.allowed_bases.clone();
            let status = run_repo_task(move || inspect_repo(&path, &bases))
                .await
                .map_err(|error| {
                    ErrorData::resource_not_found(
                        format!("Repository resource is unavailable: {}", error.message),
                        Some(json!({ "error_code": error.code })),
                    )
                })?;
            let text = serde_json::to_string_pretty(&status).map_err(|error| {
                ErrorData::internal_error(
                    format!("Could not serialize repository status: {error}"),
                    None,
                )
            })?;
            ResourceContents::text(text, request.uri)
        } else {
            return Err(ErrorData::resource_not_found(
                "Unknown sys-pulse resource URI.",
                None,
            ));
        };

        Ok(ReadResourceResult::new(vec![contents]).into())
    }
}

/// Run host inspection on Tokio's blocking pool so sampling sleeps and Git calls never
/// stall the async runtime that serves MCP requests.
async fn run_blocking<T, F>(task: F) -> Result<T, String>
where
    F: FnOnce() -> Result<T, String> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|error| format!("Background inspection task failed: {error}"))?
}

async fn run_repo_task<F>(task: F) -> Result<Value, RepoStatusError>
where
    F: FnOnce() -> Result<Value, RepoStatusError> + Send + 'static,
{
    tokio::task::spawn_blocking(task).await.map_err(|error| {
        RepoStatusError::new(
            "GIT_COMMAND_FAILED",
            format!("Background repository task failed: {error}"),
        )
    })?
}

fn sensors_result(readings: Vec<Value>, compact: bool) -> Value {
    let hottest = readings.first().cloned().unwrap_or(Value::Null);
    if compact {
        return json!({
            "sensor_count": readings.len(),
            "hottest": hottest,
        });
    }
    json!({
        "sensor_count": readings.len(),
        "hottest": hottest,
        "sensors": readings,
    })
}

fn file_locks_result(requested_path: &str, mut report: Value) -> Value {
    let holder_count = report["holders"].as_array().map_or(0, Vec::len);
    report["path"] = json!(requested_path);
    report["holder_count"] = json!(holder_count);
    report
}

fn gpu_unavailable_result(message: String) -> CallToolResult {
    CallToolResult::structured_error(json!({
        "error_code": "GPU_TELEMETRY_UNAVAILABLE",
        "message": format!("NVIDIA GPU telemetry is unavailable: {message}"),
    }))
}

fn compact_process_result(result: &Value) -> Value {
    let sort = result["sort"].as_str().unwrap_or("cpu");
    let metric = if sort == "memory" {
        "memory_bytes"
    } else {
        "cpu_percent_of_machine"
    };
    let processes = result["processes"]
        .as_array()
        .map(|processes| {
            processes
                .iter()
                .map(|process| {
                    let mut entry = serde_json::Map::new();
                    for key in ["pid", "process_count"] {
                        if let Some(value) = process.get(key) {
                            entry.insert(key.to_owned(), value.clone());
                        }
                    }
                    entry.insert("name".to_owned(), process["name"].clone());
                    entry.insert(metric.to_owned(), process[metric].clone());
                    Value::Object(entry)
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({
        "sort": sort,
        "metric": metric,
        "returned_count": processes.len(),
        "processes": processes,
    })
}

fn io_window(window_ms: Option<u64>) -> Result<Duration, CallToolResult> {
    let window_ms = window_ms.unwrap_or(DEFAULT_IO_WINDOW_MS);
    if !(MIN_IO_WINDOW_MS..=MAX_IO_WINDOW_MS).contains(&window_ms) {
        return Err(CallToolResult::structured_error(json!({
            "error_code": "INVALID_WINDOW",
            "message": format!(
                "window_ms must be between {MIN_IO_WINDOW_MS} and {MAX_IO_WINDOW_MS}."
            ),
        })));
    }
    Ok(Duration::from_millis(window_ms))
}

fn sum_field(entries: &[Value], field: &str) -> f64 {
    let total = entries
        .iter()
        .filter_map(|entry| entry[field].as_f64())
        .sum::<f64>();
    (total * 100.0).round() / 100.0
}

fn network_io_result(
    interfaces: Vec<Value>,
    window: Duration,
    include_idle: bool,
    compact: bool,
) -> Value {
    let is_active = |interface: &Value| {
        interface["total_received_bytes"].as_u64().unwrap_or(0) > 0
            || interface["total_transmitted_bytes"].as_u64().unwrap_or(0) > 0
    };
    let active_interface_count = interfaces.iter().filter(|entry| is_active(entry)).count();
    let interfaces: Vec<Value> = interfaces
        .into_iter()
        .filter(|entry| include_idle || is_active(entry))
        .collect();
    let mut result = json!({
        "window_ms": window.as_millis() as u64,
        "total_received_bytes_per_sec": sum_field(&interfaces, "received_bytes_per_sec"),
        "total_transmitted_bytes_per_sec": sum_field(&interfaces, "transmitted_bytes_per_sec"),
        "active_interface_count": active_interface_count,
    });
    if !compact {
        result["interfaces"] = json!(interfaces);
    }
    result
}

fn disk_io_result(disks: Vec<Value>, window: Duration, compact: bool) -> Value {
    let mut result = json!({
        "window_ms": window.as_millis() as u64,
        "total_read_bytes_per_sec": sum_field(&disks, "read_bytes_per_sec"),
        "total_written_bytes_per_sec": sum_field(&disks, "written_bytes_per_sec"),
    });
    if !compact {
        result["disks"] = json!(disks);
    }
    result
}

/// Default cache folders plus validated, de-duplicated extra names.
fn cache_names(extra: Option<&[String]>) -> Result<Vec<String>, RepoStatusError> {
    let extra = extra.unwrap_or_default();
    if extra.len() > MAX_EXTRA_CACHES {
        return Err(RepoStatusError::new(
            "INVALID_CACHE_NAME",
            format!("Provide at most {MAX_EXTRA_CACHES} extra_caches names."),
        ));
    }
    let mut names: Vec<String> = DEFAULT_WORKSPACE_CACHES
        .iter()
        .map(|name| (*name).to_owned())
        .collect();
    for name in extra {
        let valid = !name.is_empty()
            && name.len() <= 64
            && name != "."
            && name != ".."
            && !name.contains(['/', '\\', ':']);
        if !valid {
            return Err(RepoStatusError::new(
                "INVALID_CACHE_NAME",
                format!("extra_caches entry {name:?} must be a plain top-level folder name."),
            ));
        }
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    Ok(names)
}

fn compact_port_result(result: &Value) -> Value {
    let ports = result["ports"].as_array().cloned().unwrap_or_default();
    let mut compact = json!({
        "ports": ports.iter().map(|port| json!({
            "port": port["port"],
            "listening": port["listening"],
            "owner_pids": port["owners"].as_array().into_iter()
                .flatten()
                .filter_map(|owner| owner["pid"].as_u64())
                .collect::<Vec<_>>(),
            "attribution_available": port["attribution_available"],
        })).collect::<Vec<_>>(),
    });
    for key in ["listening_port_count", "truncated"] {
        if let Some(value) = result.get(key) {
            compact[key] = value.clone();
        }
    }
    compact
}

fn compact_gpu_result(result: &Value) -> Value {
    let gpus = result["gpus"].as_array().cloned().unwrap_or_default();
    json!({
        "gpu_count": gpus.len(),
        "gpus": gpus.iter().map(|gpu| json!({
            "index": gpu["index"],
            "name": gpu["name"],
            "gpu_utilization_percent": gpu["gpu_utilization_percent"],
        })).collect::<Vec<_>>(),
    })
}

fn workspace_pulse_data(
    requested_path: &str,
    bases: &[PathBuf],
    compact: bool,
    cache_names: &[String],
) -> Result<Value, RepoStatusError> {
    let repository = resolve_repo_path(requested_path, bases)?;
    let mut status = inspect_repo_at(&repository)?;
    let upstream = run_git(
        &repository,
        [
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
    )?;
    let (unpushed_commit_count, upstream_status) = if upstream.status.success() {
        let output = run_git(&repository, ["rev-list", "--count", "@{upstream}..HEAD"])?;
        if !output.status.success() {
            return Err(git_command_error(&output));
        }
        (
            nonempty_stdout(&output).and_then(|count| count.parse::<u64>().ok()),
            Some("configured".to_owned()),
        )
    } else {
        (None, Some("not_configured".to_owned()))
    };

    let caches = workspace_cache_sizes(&repository, cache_names)?;
    let cache_total_bytes = caches
        .values()
        .filter_map(|cache| cache["size_bytes"].as_u64())
        .sum::<u64>();
    status["unpushed_commit_count"] = unpushed_commit_count
        .map(Value::from)
        .unwrap_or(Value::Null);
    status["upstream_status"] = json!(upstream_status);
    if compact {
        Ok(json!({
            "path": status["path"],
            "branch": status["branch"],
            "dirty_file_count": status["dirty_file_count"],
            "unpushed_commit_count": status["unpushed_commit_count"],
            "upstream_status": status["upstream_status"],
            "cache_count": caches.values().filter(|cache| cache["exists"] == true).count(),
            "cache_total_bytes": cache_total_bytes,
        }))
    } else {
        status["build_caches"] = json!(caches);
        status["cache_total_bytes"] = json!(cache_total_bytes);
        Ok(status)
    }
}

fn workspace_cache_sizes(
    repository: &Path,
    cache_names: &[String],
) -> Result<BTreeMap<String, Value>, RepoStatusError> {
    cache_names
        .iter()
        .map(|name| {
            let path = repository.join(name);
            match fs::symlink_metadata(&path) {
                Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
                    let size = directory_size_without_symlinks(&path)?;
                    Ok((
                        name.clone(),
                        json!({
                            "exists": true,
                            "size_bytes": size,
                        }),
                    ))
                }
                Ok(_) => Ok((
                    name.clone(),
                    json!({
                        "exists": false,
                        "size_bytes": 0,
                    }),
                )),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok((
                    name.clone(),
                    json!({
                        "exists": false,
                        "size_bytes": 0,
                    }),
                )),
                Err(error) => Err(RepoStatusError::new(
                    "CACHE_INSPECTION_FAILED",
                    format!("Could not inspect {}: {error}", path.display()),
                )),
            }
        })
        .collect()
}

fn directory_size_without_symlinks(root: &Path) -> Result<u64, RepoStatusError> {
    let mut pending = vec![root.to_path_buf()];
    let mut total = 0u64;
    while let Some(directory) = pending.pop() {
        let entries = fs::read_dir(&directory).map_err(|error| {
            RepoStatusError::new(
                "CACHE_INSPECTION_FAILED",
                format!("Could not read {}: {error}", directory.display()),
            )
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                RepoStatusError::new(
                    "CACHE_INSPECTION_FAILED",
                    format!("Could not inspect a cache entry: {error}"),
                )
            })?;
            let file_type = entry.file_type().map_err(|error| {
                RepoStatusError::new(
                    "CACHE_INSPECTION_FAILED",
                    format!("Could not inspect {}: {error}", entry.path().display()),
                )
            })?;
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                pending.push(entry.path());
            } else if file_type.is_file() {
                total = total.saturating_add(
                    entry
                        .metadata()
                        .map_err(|error| {
                            RepoStatusError::new(
                                "CACHE_INSPECTION_FAILED",
                                format!(
                                    "Could not read metadata for {}: {error}",
                                    entry.path().display()
                                ),
                            )
                        })?
                        .len(),
                );
            }
        }
    }
    Ok(total)
}

#[derive(Debug)]
struct RepoStatusError {
    code: &'static str,
    message: String,
}

impl RepoStatusError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

fn inspect_repo(requested_path: &str, bases: &[PathBuf]) -> Result<Value, RepoStatusError> {
    let repository = resolve_repo_path(requested_path, bases)?;
    inspect_repo_at(&repository)
}

fn inspect_repo_at(repository: &Path) -> Result<Value, RepoStatusError> {
    let probe = run_git(repository, ["rev-parse", "--is-inside-work-tree"])?;
    if !probe.status.success() || String::from_utf8_lossy(&probe.stdout).trim() != "true" {
        return Err(RepoStatusError::new(
            "NOT_A_GIT_REPOSITORY",
            "The requested directory is not inside a Git working tree.",
        ));
    }

    let branch_output = run_git(repository, ["branch", "--show-current"])?;
    if !branch_output.status.success() {
        return Err(git_command_error(&branch_output));
    }
    let branch = nonempty_stdout(&branch_output);

    let status_output = run_git(
        repository,
        ["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )?;
    if !status_output.status.success() {
        return Err(git_command_error(&status_output));
    }
    let dirty_file_count = count_dirty_files(&status_output.stdout);

    let commit_output = run_git(repository, ["log", "-1", "--pretty=format:%h %s"])?;
    let recent_commit = if commit_output.status.success() {
        nonempty_stdout(&commit_output)
    } else if commit_output.status.code() == Some(128) {
        None
    } else {
        return Err(git_command_error(&commit_output));
    };

    Ok(json!({
        "path": repository,
        "branch": branch,
        "dirty_file_count": dirty_file_count,
        "recent_commit": recent_commit,
    }))
}

fn resolve_repo_path(requested_path: &str, bases: &[PathBuf]) -> Result<PathBuf, RepoStatusError> {
    resolve_allowed_path(requested_path, bases, true)
}

/// Resolve a relative path beneath an allowed base. `require_dir` limits matches to
/// directories (repositories); otherwise any existing file or directory matches.
fn resolve_allowed_path(
    requested_path: &str,
    bases: &[PathBuf],
    require_dir: bool,
) -> Result<PathBuf, RepoStatusError> {
    let path = Path::new(requested_path);
    let traverses_parent = path.components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    });
    if requested_path.trim().is_empty() || path.is_absolute() || traverses_parent {
        return Err(RepoStatusError::new(
            "INVALID_PATH",
            "Path must be a non-empty relative path without parent traversal.",
        ));
    }

    for base in bases {
        let candidate = match fs::canonicalize(base.join(path)) {
            Ok(candidate) => candidate,
            Err(_) => continue,
        };
        let kind_matches = if require_dir {
            candidate.is_dir()
        } else {
            candidate.is_dir() || candidate.is_file()
        };
        if candidate.starts_with(base) && kind_matches {
            return Ok(candidate);
        }
    }

    let base_names = bases
        .iter()
        .map(|base| {
            base.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| display_base(base))
        })
        .collect::<Vec<_>>()
        .join(", ");
    let kind = if require_dir {
        "directory"
    } else {
        "file or directory"
    };
    Err(RepoStatusError::new(
        "PATH_NOT_ALLOWED",
        format!(
            "The path does not resolve to an existing {kind} beneath an allowed base. \
             Allowed bases: {base_names}. Read {ALLOWED_BASES_URI} for their full paths."
        ),
    ))
}

/// Render a canonical base path without the Windows verbatim (`\\?\`) prefix.
fn display_base(path: &Path) -> String {
    let rendered = path.display().to_string();
    if let Some(rest) = rendered.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = rendered.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        rendered
    }
}

fn allowed_bases_data(bases: &[PathBuf]) -> Value {
    json!({
        "allowed_bases": bases.iter().map(|base| display_base(base.as_path())).collect::<Vec<_>>(),
        "path_rule": "Pass repository paths relative to one of these directories, for example \
                      \"my-repo\", or \".\" for a base that is itself the repository. Absolute \
                      paths and \"..\" segments are rejected.",
    })
}

fn run_git<const N: usize>(
    repository: &Path,
    arguments: [&str; N],
) -> Result<Output, RepoStatusError> {
    Command::new("git")
        .arg("-c")
        .arg("core.fsmonitor=false")
        .arg("-C")
        .arg(repository)
        .args(arguments)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .map_err(|error| {
            RepoStatusError::new("GIT_UNAVAILABLE", format!("Could not run Git: {error}"))
        })
}

fn git_command_error(output: &Output) -> RepoStatusError {
    RepoStatusError::new(
        "GIT_COMMAND_FAILED",
        String::from_utf8_lossy(&output.stderr).trim().to_owned(),
    )
}

fn nonempty_stdout(output: &Output) -> Option<String> {
    let value = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!value.is_empty()).then_some(value)
}

fn count_dirty_files(status: &[u8]) -> usize {
    let mut records = status
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty());
    let mut count = 0;
    while let Some(record) = records.next() {
        if record.len() < 3 {
            continue;
        }
        count += 1;
        if record[..2].contains(&b'R') || record[..2].contains(&b'C') {
            records.next();
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::{
        DiagnoseBottleneckArguments, PrePushCheckArguments, ProcessSort, RepoStatusError,
        SysPulseServer, TopProcessesInput, allowed_bases_data, compact_gpu_result,
        compact_port_result, compact_process_result, count_dirty_files, display_base,
        gpu_unavailable_result, resolve_repo_path, workspace_cache_sizes,
    };
    use rmcp::{ServerHandler, handler::server::wrapper::Parameters};
    use serde_json::json;
    use std::{
        fs,
        path::PathBuf,
        sync::Arc,
        time::{SystemTime, UNIX_EPOCH},
    };

    fn temporary_directory(name: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock is after Unix epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "sys-pulse-mcp-{name}-{}-{unique}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("temporary directory should be created");
        fs::canonicalize(path).expect("temporary directory should canonicalize")
    }

    fn error_code(result: Result<PathBuf, RepoStatusError>) -> &'static str {
        result.expect_err("path should fail validation").code
    }

    #[test]
    fn resolves_directory_within_allowed_base() {
        let root = temporary_directory("allowed");
        let child = root.join("repo");
        fs::create_dir(&child).expect("child directory should be created");

        let resolved =
            resolve_repo_path("repo", std::slice::from_ref(&root)).expect("path should resolve");
        assert_eq!(
            resolved,
            fs::canonicalize(child).expect("child should canonicalize")
        );
        fs::remove_dir_all(root).expect("test directory should be removed");
    }

    #[test]
    fn rejects_parent_traversal_and_absolute_paths() {
        let root = temporary_directory("invalid");

        assert_eq!(
            error_code(resolve_repo_path("../outside", std::slice::from_ref(&root))),
            "INVALID_PATH"
        );
        assert_eq!(
            error_code(resolve_repo_path(
                root.to_string_lossy().as_ref(),
                std::slice::from_ref(&root)
            )),
            "INVALID_PATH"
        );

        fs::remove_dir_all(root).expect("test directory should be removed");
    }

    #[test]
    fn rejects_paths_that_escape_or_do_not_exist_under_the_base() {
        let root = temporary_directory("boundary");
        let outside = temporary_directory("outside");
        let outside_name = outside
            .file_name()
            .expect("temporary directory has a name")
            .to_string_lossy();

        assert_eq!(
            error_code(resolve_repo_path(
                &outside_name,
                std::slice::from_ref(&root)
            )),
            "PATH_NOT_ALLOWED"
        );
        assert_eq!(
            error_code(resolve_repo_path("missing", std::slice::from_ref(&root))),
            "PATH_NOT_ALLOWED"
        );

        fs::remove_dir_all(root).expect("test directory should be removed");
        fs::remove_dir_all(outside).expect("test directory should be removed");
    }

    #[test]
    fn path_not_allowed_error_names_the_allowed_bases() {
        let root = temporary_directory("named-base");
        let root_name = root
            .file_name()
            .expect("temporary directory has a name")
            .to_string_lossy()
            .into_owned();

        let error = resolve_repo_path("missing", std::slice::from_ref(&root))
            .expect_err("missing directory should be rejected");
        assert_eq!(error.code, "PATH_NOT_ALLOWED");
        assert!(error.message.contains(&root_name));
        assert!(error.message.contains("sys://config/allowed-bases"));

        fs::remove_dir_all(root).expect("test directory should be removed");
    }

    #[test]
    fn allowed_bases_data_lists_display_paths_and_rule() {
        let data = allowed_bases_data(&[PathBuf::from("base-one"), PathBuf::from("base-two")]);
        assert_eq!(data["allowed_bases"][0], "base-one");
        assert_eq!(data["allowed_bases"][1], "base-two");
        let rule = data["path_rule"].as_str().expect("rule is text");
        assert!(rule.contains("relative"));
    }

    #[test]
    fn display_base_strips_windows_verbatim_prefixes() {
        assert_eq!(
            display_base(&PathBuf::from(r"\\?\C:\Work\Projects")),
            r"C:\Work\Projects"
        );
        assert_eq!(
            display_base(&PathBuf::from(r"\\?\UNC\server\share")),
            r"\\server\share"
        );
        assert_eq!(display_base(&PathBuf::from("plain/base")), "plain/base");
    }

    #[test]
    fn counts_changed_files_in_nul_delimited_porcelain_output() {
        let status = b" M modified file\0?? untracked file\0R  renamed file\0old name\0";
        assert_eq!(count_dirty_files(status), 3);
    }

    #[test]
    fn advertises_tools_prompts_and_resources() {
        let server = SysPulseServer::with_mock_provider(vec![
            std::env::current_dir().expect("current directory should be available"),
        ])
        .expect("mock-backed server should use its default allowed base");
        let info = server.get_info();

        assert!(info.capabilities.tools.is_some());
        assert!(info.capabilities.prompts.is_some());
        assert!(info.capabilities.resources.is_some());
    }

    #[tokio::test]
    async fn bottleneck_prompt_includes_symptom_and_optional_workload() {
        let server = SysPulseServer::with_mock_provider(vec![
            std::env::current_dir().expect("current directory should be available"),
        ])
        .expect("mock-backed server should use its default allowed base");
        let prompt = server
            .diagnose_bottleneck(Parameters(DiagnoseBottleneckArguments {
                symptom: "slow builds".to_owned(),
                workload: Some("parallel Rust compilation".to_owned()),
            }))
            .await;
        let output = serde_json::to_string(&prompt).expect("prompt serializes");

        assert!(output.contains("slow builds"));
        assert!(output.contains("parallel Rust compilation"));
        assert!(output.contains("Current telemetry snapshot"));
    }

    #[tokio::test]
    async fn pre_push_prompt_reports_repository_status_or_validation_error() {
        let server = SysPulseServer::with_mock_provider(vec![
            std::env::current_dir().expect("current directory should be available"),
        ])
        .expect("mock-backed server should use its default allowed base");
        let prompt = server
            .pre_push_check(Parameters(PrePushCheckArguments {
                path: "../outside".to_owned(),
            }))
            .await;
        let output = serde_json::to_string(&prompt).expect("prompt serializes");

        assert!(output.contains("read-only"));
        assert!(output.contains("INVALID_PATH"));
    }

    #[tokio::test]
    async fn mock_provider_drives_process_and_port_handlers_deterministically() {
        let server = SysPulseServer::with_mock_provider(vec![
            std::env::current_dir().expect("current directory should be available"),
        ])
        .expect("mock-backed server should initialize");
        let processes = server
            .top_processes(Parameters(TopProcessesInput {
                limit: Some(1),
                sort: Some(ProcessSort::Cpu),
                compact: Some(false),
                group_by_name: None,
            }))
            .await;
        let process_data = processes
            .structured_content
            .expect("structured process result");
        assert_eq!(process_data["processes"][0]["name"], "mock-indexer");
        assert_eq!(process_data["processes"][0]["cpu_percent_of_machine"], 6.25);
        assert_eq!(process_data["logical_cpus"], 4);
        assert_eq!(process_data["processes"].as_array().unwrap().len(), 1);

        let compact = server
            .top_processes(Parameters(TopProcessesInput {
                limit: Some(3),
                sort: Some(ProcessSort::Memory),
                compact: Some(true),
                group_by_name: None,
            }))
            .await
            .structured_content
            .expect("structured compact result");
        assert_eq!(compact["returned_count"], 3);
        assert_eq!(compact["processes"][0]["memory_bytes"], 4096);
        assert!(compact["processes"][0].get("cpu_usage_percent").is_none());

        let ports = server
            .port_check(Parameters(super::PortCheckInput {
                ports: Some(vec![8080, 9000]),
                compact: Some(true),
            }))
            .await;
        let port_data = ports.structured_content.expect("structured port result");
        assert_eq!(port_data["ports"][0]["listening"], true);
        assert_eq!(port_data["ports"][0]["owner_pids"][0], 7);
        assert_eq!(port_data["ports"][1]["listening"], false);
    }

    #[tokio::test]
    async fn rejects_empty_or_oversized_port_requests_before_provider_lookup() {
        let server = SysPulseServer::with_mock_provider(vec![
            std::env::current_dir().expect("current directory should be available"),
        ])
        .expect("mock-backed server should initialize");
        for ports in [Vec::new(), vec![1; 65]] {
            let result = server
                .port_check(Parameters(super::PortCheckInput {
                    ports: Some(ports),
                    compact: None,
                }))
                .await;
            assert_eq!(result.is_error, Some(true));
        }
    }

    #[test]
    fn compact_port_result_omits_process_details() {
        let result = compact_port_result(&json!({
            "ports": [{
                "port": 8080,
                "listening": true,
                "owners": [{"pid": 7, "process_name": "secret", "command_line": "details"}],
                "attribution_available": true,
            }]
        }));

        assert_eq!(result["ports"][0]["owner_pids"][0], 7);
        assert!(result["ports"][0].get("owners").is_none());

        let listing = compact_port_result(&json!({
            "listening_port_count": 300,
            "truncated": true,
            "ports": [],
        }));
        assert_eq!(listing["listening_port_count"], 300);
        assert_eq!(listing["truncated"], true);
    }

    #[test]
    fn unavailable_gpu_is_returned_as_a_structured_tool_error() {
        let result = gpu_unavailable_result("NVML is unavailable".to_owned());

        assert_eq!(result.is_error, Some(true));
        assert_eq!(
            result
                .structured_content
                .expect("structured error")
                .get("error_code"),
            Some(&serde_json::Value::String(
                "GPU_TELEMETRY_UNAVAILABLE".to_owned()
            ))
        );
    }

    #[test]
    fn server_rejects_nonexistent_allow_directories() {
        let error = SysPulseServer::with_allowed_bases_and_provider(
            vec![PathBuf::from("a-directory-that-does-not-exist")],
            Arc::new(crate::telemetry::MockTelemetryProvider::default()),
        )
        .err()
        .expect("missing base directory must fail startup");

        assert!(error.contains("Could not resolve allow directory"));
    }

    #[test]
    fn cache_sizing_counts_nested_regular_files_and_ignores_missing_caches() {
        let root = temporary_directory("cache-sizing");
        let target = root.join("target");
        fs::create_dir_all(target.join("nested")).expect("cache directories created");
        fs::write(target.join("one.bin"), [0; 3]).expect("cache file written");
        fs::write(target.join("nested").join("two.bin"), [0; 5])
            .expect("nested cache file written");

        let names =
            super::cache_names(Some(&["custom-cache".to_owned()][..])).expect("valid names");
        fs::create_dir_all(root.join("custom-cache")).expect("custom cache created");
        fs::write(root.join("custom-cache").join("data.bin"), [0; 2]).expect("custom file");
        let sizes = workspace_cache_sizes(&root, &names).expect("cache sizes inspected");
        assert_eq!(sizes["custom-cache"]["size_bytes"], 2);
        assert_eq!(sizes[".next"]["exists"], false);
        assert_eq!(sizes["target"]["exists"], true);
        assert_eq!(sizes["target"]["size_bytes"], 8);
        assert_eq!(sizes["node_modules"]["exists"], false);
        fs::remove_dir_all(root).expect("test directory removed");
    }

    #[test]
    fn compact_diagnostic_results_keep_only_summary_fields() {
        let process_result = compact_process_result(&json!({
            "sort": "memory",
            "processes": [
                {"pid": 42, "name": "compiler", "memory_bytes": 2048, "cpu_usage_percent": 5.0},
                {"pid": 43, "name": "worker", "memory_bytes": 1024, "cpu_usage_percent": 3.0}
            ]
        }));
        assert_eq!(process_result["returned_count"], 2);
        assert_eq!(process_result["metric"], "memory_bytes");
        assert_eq!(process_result["processes"][1]["name"], "worker");
        assert_eq!(process_result["processes"][1]["memory_bytes"], 1024);
        assert!(
            process_result["processes"][0]
                .get("cpu_usage_percent")
                .is_none()
        );

        let gpu_result = compact_gpu_result(&json!({
            "gpus": [{
                "index": 0,
                "name": "GPU",
                "gpu_utilization_percent": 25,
                "memory_utilization_percent": 10,
                "vram_used_bytes": 1000
            }]
        }));
        assert_eq!(gpu_result["gpu_count"], 1);
        assert!(gpu_result["gpus"][0].get("vram_used_bytes").is_none());
    }

    fn mock_server() -> SysPulseServer {
        SysPulseServer::with_mock_provider(vec![
            std::env::current_dir().expect("current directory should be available"),
        ])
        .expect("mock-backed server should initialize")
    }

    #[tokio::test]
    async fn grouped_top_processes_sum_same_named_processes() {
        let result = mock_server()
            .top_processes(Parameters(TopProcessesInput {
                limit: Some(5),
                sort: Some(ProcessSort::Memory),
                compact: Some(true),
                group_by_name: Some(true),
            }))
            .await
            .structured_content
            .expect("structured result");
        assert_eq!(result["processes"][0]["name"], "mock-worker");
        assert_eq!(result["processes"][0]["process_count"], 2);
        assert_eq!(result["processes"][0]["memory_bytes"], 5120);
        assert!(result["processes"][0].get("pid").is_none());
    }

    #[tokio::test]
    async fn port_check_without_ports_lists_every_listener() {
        let result = mock_server()
            .port_check(Parameters(super::PortCheckInput {
                ports: None,
                compact: None,
            }))
            .await
            .structured_content
            .expect("structured result");
        assert_eq!(result["listening_port_count"], 1);
        assert_eq!(result["truncated"], false);
        assert_eq!(result["ports"][0]["port"], 8080);
        assert_eq!(result["ports"][0]["local_addresses"][0], "127.0.0.1");
    }

    #[tokio::test]
    async fn network_io_hides_idle_interfaces_and_sums_rates() {
        let server = mock_server();
        let result = server
            .network_io(Parameters(super::NetworkIoInput {
                window_ms: Some(100),
                include_idle: None,
                compact: None,
            }))
            .await
            .structured_content
            .expect("structured result");
        assert_eq!(
            result["interfaces"].as_array().expect("interfaces").len(),
            1
        );
        assert_eq!(result["total_received_bytes_per_sec"], 2048.0);
        assert_eq!(result["active_interface_count"], 1);

        let invalid = server
            .network_io(Parameters(super::NetworkIoInput {
                window_ms: Some(10),
                include_idle: None,
                compact: None,
            }))
            .await;
        assert_eq!(invalid.is_error, Some(true));
        assert_eq!(
            invalid.structured_content.expect("error")["error_code"],
            "INVALID_WINDOW"
        );
    }

    #[tokio::test]
    async fn compact_disk_io_returns_only_totals() {
        let result = mock_server()
            .disk_io(Parameters(super::DiskIoInput {
                window_ms: None,
                compact: Some(true),
            }))
            .await
            .structured_content
            .expect("structured result");
        assert_eq!(result["total_read_bytes_per_sec"], 4096.0);
        assert_eq!(result["window_ms"], 1000);
        assert!(result.get("disks").is_none());
    }

    #[test]
    fn cache_names_reject_paths_and_deduplicate_defaults() {
        for bad in ["../up", "a/b", "C:", "", ".."] {
            let error = super::cache_names(Some(&[bad.to_owned()][..])).expect_err("invalid name");
            assert_eq!(error.code, "INVALID_CACHE_NAME");
        }
        let names = super::cache_names(Some(&["target".to_owned(), "out".to_owned()][..]))
            .expect("valid names");
        assert_eq!(names.iter().filter(|name| *name == "target").count(), 1);
        assert!(names.contains(&"out".to_owned()));
    }

    #[tokio::test]
    async fn sensors_rank_hottest_first_and_compact_drops_the_list() {
        let full = mock_server()
            .sensors(Parameters(super::SensorsInput { compact: None }))
            .await
            .structured_content
            .expect("structured result");
        assert_eq!(full["sensor_count"], 2);
        assert_eq!(full["hottest"]["label"], "Mock CPU Package");
        assert_eq!(full["hottest"]["status"], "hot");
        assert_eq!(full["sensors"][1]["critical_celsius"], 84.8);

        let compact = mock_server()
            .sensors(Parameters(super::SensorsInput {
                compact: Some(true),
            }))
            .await
            .structured_content
            .expect("structured result");
        assert!(compact.get("sensors").is_none());
        assert_eq!(compact["hottest"]["temperature_celsius"], 92.0);
    }

    #[tokio::test]
    async fn file_locks_resolves_files_beneath_allowed_bases_only() {
        let result = mock_server()
            .file_locks(Parameters(super::FileLocksInput {
                path: "Cargo.toml".to_owned(),
            }))
            .await;
        let content = result.structured_content.expect("structured result");
        assert_eq!(content["path"], "Cargo.toml");
        assert_eq!(content["holder_count"], 1);
        assert_eq!(content["holders"][0]["name"], "mock-worker");

        for (path, code) in [
            ("../outside.txt", "INVALID_PATH"),
            ("missing-file.txt", "PATH_NOT_ALLOWED"),
        ] {
            let error = mock_server()
                .file_locks(Parameters(super::FileLocksInput {
                    path: path.to_owned(),
                }))
                .await;
            assert_eq!(error.is_error, Some(true));
            let content = error.structured_content.expect("structured error");
            assert_eq!(content["error_code"], code, "{path}");
        }
    }

    #[test]
    fn every_tool_advertises_an_object_output_schema() {
        let tools = mock_server().tool_router.list_all();
        assert_eq!(tools.len(), 11);
        for tool in tools {
            let schema = tool.output_schema.expect("output schema");
            assert_eq!(schema["type"], "object", "{}", tool.name);
        }
    }
}
