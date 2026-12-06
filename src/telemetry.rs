use std::{
    collections::{BTreeMap, BTreeSet, HashMap, VecDeque},
    net::IpAddr,
    path::Path,
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use netstat2::{AddressFamilyFlags, ProtocolFlags, ProtocolSocketInfo, TcpState, get_sockets_info};
use nvml_wrapper::{Nvml, enum_wrappers::device::TemperatureSensor};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sysinfo::{
    Components, Disks, MINIMUM_CPU_UPDATE_INTERVAL, Networks, ProcessRefreshKind,
    ProcessesToUpdate, System, UpdateKind,
};

pub const DEFAULT_HISTORY_CAPACITY: usize = 150;
/// Gap between the two CPU refreshes needed to compute usage deltas.
const CPU_SAMPLE_WINDOW: Duration = Duration::from_millis(200);
const REDACTED: &str = "***";
/// Maximum PIDs listed for one grouped process name.
const MAX_GROUP_PIDS: usize = 10;
const SECRET_NAME_HINTS: [&str; 12] = [
    "token",
    "secret",
    "password",
    "passwd",
    "pwd",
    "apikey",
    "api-key",
    "api_key",
    "auth",
    "credential",
    "cookie",
    "session",
];

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ProcessSort {
    #[default]
    Cpu,
    Memory,
}

/// One process as reported by the host, before ranking or grouping.
#[derive(Clone, Debug, PartialEq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
    /// Percent of one logical CPU; can exceed 100 on multi-core machines.
    pub cpu_usage_percent: f32,
    pub memory_bytes: u64,
    /// PID of the parent process, when the OS reports one.
    pub parent_pid: Option<u32>,
}

/// All processes plus the logical CPU count used to normalize CPU usage.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProcessSnapshot {
    pub logical_cpus: usize,
    pub processes: Vec<ProcessInfo>,
}

pub trait TelemetryProvider: Send + Sync + 'static {
    fn system_overview(&self) -> Result<Value, String>;
    fn disk_usage(&self) -> Result<Value, String>;
    fn processes(&self) -> Result<ProcessSnapshot, String>;
    fn gpu_telemetry(&self) -> Result<Vec<Value>, String>;
    /// Owners of listening TCP sockets for `ports`, or for every listening port when `None`.
    fn port_owners(&self, ports: Option<&[u16]>) -> Result<Vec<Value>, String>;
    /// Per-interface network throughput measured over `window`.
    fn network_io(&self, window: Duration) -> Result<Vec<Value>, String>;
    /// Per-disk read/write throughput measured over `window`.
    fn disk_io(&self, window: Duration) -> Result<Vec<Value>, String>;
    /// Readable temperature sensors, hottest first. Empty when the OS exposes none.
    fn sensors(&self) -> Result<Vec<Value>, String>;
    /// Processes holding `target` (a file or folder) open. Returns
    /// `file_locks::UNSUPPORTED_MESSAGE` as the error on unsupported platforms.
    fn file_holders(&self, target: &Path) -> Result<Value, String>;
    fn sample(&self) -> Result<TelemetrySample, String>;
}

pub struct SystemTelemetryProvider {
    system: Mutex<System>,
}

impl SystemTelemetryProvider {
    pub fn new() -> Result<Self, String> {
        Ok(Self {
            system: Mutex::new(System::new().map_err(|error| error.to_string())?),
        })
    }

    fn with_system<T>(
        &self,
        operation: impl FnOnce(&mut System) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut system = self
            .system
            .lock()
            .map_err(|error| format!("System telemetry lock is poisoned: {error}"))?;
        operation(&mut system)
    }
}

impl TelemetryProvider for SystemTelemetryProvider {
    fn system_overview(&self) -> Result<Value, String> {
        // Release the lock while waiting so the sampler and other tools are not blocked.
        self.with_system(|system| {
            system.refresh_cpu_all();
            Ok(())
        })?;
        std::thread::sleep(CPU_SAMPLE_WINDOW.max(MINIMUM_CPU_UPDATE_INTERVAL));
        self.with_system(|system| {
            system.refresh_cpu_all();
            system.refresh_memory();
            Ok(json!({
                "cpu_count": system.cpus().len(),
                "cpu_usage_percent": system.global_cpu_usage(),
                "memory_total_bytes": system.total_memory(),
                "memory_available_bytes": system.available_memory(),
                "os_name": System::name().map_err(|error| error.to_string())?,
                "os_version": System::os_version().map_err(|error| error.to_string())?,
                "os_long_version": System::long_os_version().map_err(|error| error.to_string())?,
                "host_name": System::host_name().map_err(|error| error.to_string())?,
                "uptime_seconds": System::uptime().map_err(|error| error.to_string())?,
            }))
        })
    }

    fn disk_usage(&self) -> Result<Value, String> {
        let disks = Disks::new_with_refreshed_list().map_err(|error| error.to_string())?;
        let entries: Vec<Value> = disks
            .iter()
            .map(|disk| {
                json!({
                    "name": disk.name().to_string_lossy(),
                    "file_system": disk.file_system().to_string_lossy(),
                    "mount_point": disk.mount_point().to_string_lossy(),
                    "total_space_bytes": disk.total_space(),
                    "available_space_bytes": disk.available_space(),
                })
            })
            .collect();
        Ok(json!({ "disks": entries }))
    }

    fn processes(&self) -> Result<ProcessSnapshot, String> {
        let refresh = ProcessRefreshKind::nothing().with_cpu().with_memory();
        self.with_system(|system| {
            if system.cpus().is_empty() {
                system.refresh_cpu_all();
            }
            system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);
            Ok(())
        })?;
        std::thread::sleep(MINIMUM_CPU_UPDATE_INTERVAL);
        self.with_system(|system| {
            system.refresh_processes_specifics(ProcessesToUpdate::All, true, refresh);
            Ok(ProcessSnapshot {
                logical_cpus: system.cpus().len().max(1),
                processes: system
                    .processes()
                    .iter()
                    .map(|(pid, process)| ProcessInfo {
                        pid: pid.as_u32(),
                        name: process.name().to_string_lossy().into_owned(),
                        cpu_usage_percent: process.cpu_usage(),
                        memory_bytes: process.memory(),
                        parent_pid: process.parent().map(|parent| parent.as_u32()),
                    })
                    .collect(),
            })
        })
    }

    fn gpu_telemetry(&self) -> Result<Vec<Value>, String> {
        let nvml = Nvml::init().map_err(|error| error.to_string())?;
        let count = nvml.device_count().map_err(|error| error.to_string())?;
        if count == 0 {
            return Err("NVML found no NVIDIA GPUs.".to_owned());
        }

        (0..count)
            .map(|index| {
                let device = nvml
                    .device_by_index(index)
                    .map_err(|error| error.to_string())?;
                let memory = device.memory_info().map_err(|error| error.to_string())?;
                let temperature = device
                    .temperature(TemperatureSensor::Gpu)
                    .map_err(|error| error.to_string())?;
                let utilization = device
                    .utilization_rates()
                    .map_err(|error| error.to_string())?;
                Ok(json!({
                    "index": index,
                    "name": device.name().map_err(|error| error.to_string())?,
                    "vram_total_bytes": memory.total,
                    "vram_used_bytes": memory.used,
                    "vram_free_bytes": memory.free,
                    "temperature_celsius": temperature,
                    "gpu_utilization_percent": utilization.gpu,
                    "memory_utilization_percent": utilization.memory,
                }))
            })
            .collect()
    }

    fn port_owners(&self, ports: Option<&[u16]>) -> Result<Vec<Value>, String> {
        let sockets = get_sockets_info(
            AddressFamilyFlags::IPV4 | AddressFamilyFlags::IPV6,
            ProtocolFlags::TCP,
        )
        .map_err(|error| format!("Could not inspect local TCP sockets: {error}"))?;
        let listeners: Vec<(u16, IpAddr, Vec<u32>)> = sockets
            .iter()
            .filter_map(|socket| match &socket.protocol_socket_info {
                ProtocolSocketInfo::Tcp(tcp) if tcp.state == TcpState::Listen => Some((
                    tcp.local_port,
                    tcp.local_addr,
                    socket.associated_pids.clone(),
                )),
                _ => None,
            })
            .collect();
        let requested: Vec<u16> = match ports {
            Some(ports) => ports.to_vec(),
            None => listeners
                .iter()
                .map(|(port, _, _)| *port)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect(),
        };
        self.with_system(|system| {
            system.refresh_processes_specifics(
                ProcessesToUpdate::All,
                true,
                ProcessRefreshKind::nothing().with_cmd(UpdateKind::Always),
            );
            Ok(requested
                .iter()
                .map(|port| {
                    let mut owners = BTreeMap::<u32, Value>::new();
                    let mut addresses = BTreeSet::<String>::new();
                    for (_, address, pids) in listeners.iter().filter(|(local, _, _)| local == port) {
                        addresses.insert(address.to_string());
                        for pid in pids {
                            let process = system
                                .processes()
                                .iter()
                                .find(|(candidate, _)| candidate.as_u32() == *pid);
                            let owner = match process {
                                Some((_, process)) => json!({
                                    "pid": pid,
                                    "process_name": process.name().to_string_lossy(),
                                    "command_line": redact_command_line(
                                        &process
                                            .cmd()
                                            .iter()
                                            .map(|part| part.to_string_lossy().into_owned())
                                            .collect::<Vec<_>>(),
                                    ),
                                    "attribution_status": "available",
                                }),
                                None => json!({
                                    "pid": pid,
                                    "process_name": null,
                                    "command_line": null,
                                    "attribution_status": "process_details_unavailable",
                                }),
                            };
                            owners.insert(*pid, owner);
                        }
                    }
                    let listening = !addresses.is_empty();
                    let owners: Vec<Value> = owners.into_values().collect();
                    json!({
                        "port": port,
                        "listening": listening,
                        "local_addresses": addresses,
                        "owners": owners,
                        "attribution_available": !owners.is_empty(),
                        "attribution_note": if owners.is_empty() && listening {
                            Some("The socket is listening, but the operating system did not expose its PID. Elevated permissions may be required.")
                        } else {
                            None
                        },
                    })
                })
                .collect())
        })
    }

    fn network_io(&self, window: Duration) -> Result<Vec<Value>, String> {
        let mut networks =
            Networks::new_with_refreshed_list().map_err(|error| error.to_string())?;
        let started = Instant::now();
        std::thread::sleep(window);
        networks.refresh(true);
        let seconds = started.elapsed().as_secs_f64().max(0.001);
        let mut interfaces: Vec<Value> = networks
            .iter()
            .map(|(name, data)| {
                json!({
                    "name": name.to_string_lossy(),
                    "received_bytes_per_sec": round2(data.received() as f64 / seconds),
                    "transmitted_bytes_per_sec": round2(data.transmitted() as f64 / seconds),
                    "total_received_bytes": data.total_received(),
                    "total_transmitted_bytes": data.total_transmitted(),
                })
            })
            .collect();
        interfaces.sort_by(|left, right| left["name"].as_str().cmp(&right["name"].as_str()));
        Ok(interfaces)
    }

    fn disk_io(&self, window: Duration) -> Result<Vec<Value>, String> {
        let mut disks = Disks::new_with_refreshed_list().map_err(|error| error.to_string())?;
        let started = Instant::now();
        std::thread::sleep(window);
        disks.refresh(true);
        let seconds = started.elapsed().as_secs_f64().max(0.001);
        Ok(disks
            .iter()
            .map(|disk| {
                let usage = disk.usage();
                json!({
                    "name": disk.name().to_string_lossy(),
                    "mount_point": disk.mount_point().to_string_lossy(),
                    "read_bytes_per_sec": round2(usage.read_bytes as f64 / seconds),
                    "written_bytes_per_sec": round2(usage.written_bytes as f64 / seconds),
                    "total_read_bytes": usage.total_read_bytes,
                    "total_written_bytes": usage.total_written_bytes,
                })
            })
            .collect())
    }

    fn sensors(&self) -> Result<Vec<Value>, String> {
        let components =
            Components::new_with_refreshed_list().map_err(|error| error.to_string())?;
        let mut readings: Vec<Value> = (&components)
            .into_iter()
            .filter_map(|component| {
                let temperature = component.temperature().filter(|value| value.is_finite())?;
                let finite = |value: Option<f32>| value.filter(|value| value.is_finite());
                Some(sensor_reading(
                    component.label(),
                    temperature,
                    finite(component.max()),
                    finite(component.critical()),
                ))
            })
            .collect();
        readings.sort_by(|left, right| {
            let celsius = |value: &Value| value["temperature_celsius"].as_f64().unwrap_or(0.0);
            celsius(right).total_cmp(&celsius(left))
        });
        Ok(readings)
    }

    fn file_holders(&self, target: &Path) -> Result<Value, String> {
        crate::file_locks::find_holders(target)
    }

    fn sample(&self) -> Result<TelemetrySample, String> {
        self.with_system(|system| {
            system.refresh_cpu_all();
            system.refresh_memory();
            let timestamp_unix_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_err(|error| format!("System clock is before Unix epoch: {error}"))?
                .as_millis()
                .min(u64::MAX as u128) as u64;
            Ok(TelemetrySample {
                timestamp_unix_ms,
                cpu_usage_percent: f64::from(system.global_cpu_usage()),
                memory_used_bytes: system.used_memory(),
                memory_total_bytes: system.total_memory(),
                swap_used_bytes: system.used_swap(),
                swap_total_bytes: system.total_swap(),
            })
        })
    }
}

#[derive(Default)]
#[cfg(test)]
pub struct MockTelemetryProvider {
    sample_index: AtomicU64,
}

#[cfg(test)]
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(test)]
impl TelemetryProvider for MockTelemetryProvider {
    fn system_overview(&self) -> Result<Value, String> {
        Ok(json!({
            "cpu_count": 4,
            "cpu_usage_percent": 25.0,
            "memory_total_bytes": 1_073_741_824u64,
            "memory_available_bytes": 536_870_912u64,
            "os_name": "MockOS",
            "os_version": "1.0",
            "os_long_version": "MockOS 1.0",
            "host_name": "mock-host",
            "uptime_seconds": 3600,
        }))
    }

    fn disk_usage(&self) -> Result<Value, String> {
        Ok(json!({ "disks": [] }))
    }

    fn processes(&self) -> Result<ProcessSnapshot, String> {
        let process = |pid, name: &str, cpu_usage_percent, memory_bytes, parent_pid| ProcessInfo {
            pid,
            name: name.to_owned(),
            cpu_usage_percent,
            memory_bytes,
            parent_pid,
        };
        Ok(ProcessSnapshot {
            logical_cpus: 4,
            processes: vec![
                process(7, "mock-worker", 12.5, 4096, None),
                process(8, "mock-indexer", 25.0, 2048, Some(7)),
                process(9, "mock-worker", 2.5, 1024, Some(7)),
            ],
        })
    }

    fn gpu_telemetry(&self) -> Result<Vec<Value>, String> {
        Ok(vec![json!({
            "index": 0,
            "name": "Mock GPU",
            "vram_total_bytes": 8_589_934_592u64,
            "vram_used_bytes": 2_147_483_648u64,
            "vram_free_bytes": 6_442_450_944u64,
            "temperature_celsius": 45,
            "gpu_utilization_percent": 25,
            "memory_utilization_percent": 10,
        })])
    }

    fn port_owners(&self, ports: Option<&[u16]>) -> Result<Vec<Value>, String> {
        let requested = ports.map_or_else(|| vec![8080], <[u16]>::to_vec);
        Ok(requested
            .iter()
            .map(|port| {
                json!({
                    "port": port,
                    "listening": *port == 8080,
                    "local_addresses": if *port == 8080 { vec!["127.0.0.1"] } else { Vec::new() },
                    "owners": if *port == 8080 {
                        vec![json!({
                            "pid": 7,
                            "process_name": "mock-worker",
                            "command_line": "mock-worker --serve",
                            "attribution_status": "available",
                        })]
                    } else {
                        Vec::new()
                    },
                    "attribution_available": *port == 8080,
                    "attribution_note": null,
                })
            })
            .collect())
    }

    fn network_io(&self, _window: Duration) -> Result<Vec<Value>, String> {
        Ok(vec![
            json!({
                "name": "eth0",
                "received_bytes_per_sec": 2048.0,
                "transmitted_bytes_per_sec": 512.0,
                "total_received_bytes": 1_000_000u64,
                "total_transmitted_bytes": 250_000u64,
            }),
            json!({
                "name": "idle0",
                "received_bytes_per_sec": 0.0,
                "transmitted_bytes_per_sec": 0.0,
                "total_received_bytes": 0u64,
                "total_transmitted_bytes": 0u64,
            }),
        ])
    }

    fn disk_io(&self, _window: Duration) -> Result<Vec<Value>, String> {
        Ok(vec![json!({
            "name": "mock-disk",
            "mount_point": "/",
            "read_bytes_per_sec": 4096.0,
            "written_bytes_per_sec": 1024.0,
            "total_read_bytes": 10_000_000u64,
            "total_written_bytes": 5_000_000u64,
        })])
    }

    fn sensors(&self) -> Result<Vec<Value>, String> {
        Ok(vec![
            sensor_reading("Mock CPU Package", 92.0, Some(95.0), Some(100.0)),
            sensor_reading("Mock NVMe", 41.5, None, Some(84.75)),
        ])
    }

    fn file_holders(&self, _target: &Path) -> Result<Value, String> {
        Ok(json!({
            "holders": [{
                "pid": 7,
                "name": "mock-worker",
                "kind": "open_file",
                "service_name": null,
            }],
            "files_checked": 1,
            "truncated": false,
        }))
    }

    fn sample(&self) -> Result<TelemetrySample, String> {
        let index = self.sample_index.fetch_add(1, Ordering::Relaxed);
        Ok(TelemetrySample {
            timestamp_unix_ms: 1_000 + index * 2_000,
            cpu_usage_percent: 25.0,
            memory_used_bytes: 512 * 1024 * 1024 + index * 1024,
            memory_total_bytes: 1_073_741_824,
            swap_used_bytes: 64 * 1024 * 1024,
            swap_total_bytes: 256 * 1024 * 1024,
        })
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct TelemetrySample {
    pub timestamp_unix_ms: u64,
    pub cpu_usage_percent: f64,
    pub memory_used_bytes: u64,
    pub memory_total_bytes: u64,
    pub swap_used_bytes: u64,
    pub swap_total_bytes: u64,
}

#[derive(Clone, Debug)]
pub struct SampleHistory {
    capacity: usize,
    samples: VecDeque<TelemetrySample>,
}

impl Default for SampleHistory {
    fn default() -> Self {
        Self::new(DEFAULT_HISTORY_CAPACITY)
    }
}

impl SampleHistory {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            samples: VecDeque::with_capacity(capacity.max(1)),
        }
    }

    pub fn push(&mut self, sample: TelemetrySample) {
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    pub fn trends(&self) -> Value {
        let samples = &self.samples;
        if samples.is_empty() {
            return json!({
                "sample_count": 0,
                "samples": [],
                "summary": null,
            });
        }

        let mut cpu: Vec<f64> = samples
            .iter()
            .map(|sample| sample.cpu_usage_percent)
            .collect();
        cpu.sort_by(f64::total_cmp);
        let cpu_min = cpu[0];
        let cpu_max = cpu[cpu.len() - 1];
        let cpu_avg = cpu.iter().sum::<f64>() / cpu.len() as f64;
        let p95_index = ((cpu.len() as f64 * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(cpu.len() - 1);
        let memory = samples
            .iter()
            .map(|sample| sample.memory_used_bytes)
            .collect::<Vec<_>>();
        let memory_min = *memory.iter().min().expect("non-empty samples");
        let memory_max = *memory.iter().max().expect("non-empty samples");
        let memory_avg =
            memory.iter().map(|value| *value as u128).sum::<u128>() as f64 / memory.len() as f64;
        let memory_delta_mb_per_minute = memory_delta_mb_per_minute(samples);
        let rolling = json!({
            "cpu_usage_percent": {
                "min": cpu_min,
                "avg": cpu_avg,
                "max": cpu_max,
                "p95": cpu[p95_index],
            },
            "memory_used_bytes": {
                "min": memory_min,
                "avg": memory_avg,
                "max": memory_max,
                "delta_mb_per_minute": memory_delta_mb_per_minute,
            },
            "swap_used_bytes": {
                "min": samples.iter().map(|sample| sample.swap_used_bytes).min(),
                "avg": samples
                    .iter()
                    .map(|sample| sample.swap_used_bytes as u128)
                    .sum::<u128>() as f64
                    / samples.len() as f64,
                "max": samples.iter().map(|sample| sample.swap_used_bytes).max(),
            },
        });

        json!({
            "sample_count": samples.len(),
            "capacity": self.capacity,
            "sample_interval_note": "Timestamps indicate actual sample times.",
            "summary": rolling,
            "samples": samples,
        })
    }
}

impl SampleHistory {
    /// Rolling statistics without the raw sample array, for token-efficient snapshots.
    pub fn trends_summary(&self) -> Value {
        let mut trends = self.trends();
        if let Some(trends) = trends.as_object_mut() {
            trends.remove("samples");
        }
        trends
    }
}

struct RankedEntry {
    name: String,
    pids: Vec<u32>,
    parent_pid: Option<u32>,
    cpu_usage_percent: f64,
    memory_bytes: u64,
}

/// Degrees within which a reading counts as "hot" below its critical threshold.
const HOT_MARGIN_CELSIUS: f64 = 10.0;
/// "Hot" threshold for sensors that report no critical temperature.
const DEFAULT_HOT_CELSIUS: f64 = 90.0;

/// One temperature reading with a normal, hot, or critical status.
pub fn sensor_reading(
    label: &str,
    temperature: f32,
    max: Option<f32>,
    critical: Option<f32>,
) -> Value {
    let celsius = round1(f64::from(temperature));
    let critical = critical.map(|value| round1(f64::from(value)));
    let status = match critical {
        Some(limit) if celsius >= limit => "critical",
        Some(limit) if celsius >= limit - HOT_MARGIN_CELSIUS => "hot",
        None if celsius >= DEFAULT_HOT_CELSIUS => "hot",
        _ => "normal",
    };
    json!({
        "label": label,
        "temperature_celsius": celsius,
        "max_celsius": max.map(|value| round1(f64::from(value))),
        "critical_celsius": critical,
        "status": status,
    })
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// Rank processes by CPU or memory and add machine-normalized CPU usage. With
/// `group_by_name`, processes sharing an executable name are summed into one entry.
pub fn rank_processes(
    snapshot: &ProcessSnapshot,
    limit: usize,
    sort: ProcessSort,
    group_by_name: bool,
) -> Vec<Value> {
    let logical_cpus = snapshot.logical_cpus.max(1) as f64;
    let names_by_pid: HashMap<u32, &str> = snapshot
        .processes
        .iter()
        .map(|process| (process.pid, process.name.as_str()))
        .collect();
    let mut entries: Vec<RankedEntry> = if group_by_name {
        let mut groups = BTreeMap::<&str, RankedEntry>::new();
        for process in &snapshot.processes {
            let entry = groups
                .entry(process.name.as_str())
                .or_insert_with(|| RankedEntry {
                    name: process.name.clone(),
                    pids: Vec::new(),
                    parent_pid: None,
                    cpu_usage_percent: 0.0,
                    memory_bytes: 0,
                });
            entry.pids.push(process.pid);
            entry.cpu_usage_percent += f64::from(process.cpu_usage_percent);
            entry.memory_bytes += process.memory_bytes;
        }
        groups.into_values().collect()
    } else {
        snapshot
            .processes
            .iter()
            .map(|process| RankedEntry {
                name: process.name.clone(),
                pids: vec![process.pid],
                parent_pid: process.parent_pid,
                cpu_usage_percent: f64::from(process.cpu_usage_percent),
                memory_bytes: process.memory_bytes,
            })
            .collect()
    };
    match sort {
        ProcessSort::Cpu => entries
            .sort_by(|left, right| right.cpu_usage_percent.total_cmp(&left.cpu_usage_percent)),
        ProcessSort::Memory => entries.sort_by_key(|entry| std::cmp::Reverse(entry.memory_bytes)),
    }
    entries
        .into_iter()
        .take(limit)
        .map(|mut entry| {
            let mut value = json!({
                "name": entry.name,
                "cpu_usage_percent": round2(entry.cpu_usage_percent),
                "cpu_percent_of_machine": round2(entry.cpu_usage_percent / logical_cpus),
                "memory_bytes": entry.memory_bytes,
            });
            if group_by_name {
                entry.pids.sort_unstable();
                value["process_count"] = json!(entry.pids.len());
                entry.pids.truncate(MAX_GROUP_PIDS);
                value["pids"] = json!(entry.pids);
            } else {
                value["pid"] = json!(entry.pids[0]);
                value["parent_pid"] = json!(entry.parent_pid);
                value["parent_name"] = json!(
                    entry
                        .parent_pid
                        .and_then(|parent| names_by_pid.get(&parent).copied())
                );
            }
            value
        })
        .collect()
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn is_secret_name(name: &str) -> bool {
    let name = name.trim_start_matches('-').to_ascii_lowercase();
    !name.is_empty()
        && (name.ends_with("key") || SECRET_NAME_HINTS.iter().any(|hint| name.contains(hint)))
}

/// Mask credentials embedded in a URL: `user:password@` and secret-looking query values.
fn redact_url_credentials(value: &str) -> String {
    let Some(scheme_end) = value.find("://") else {
        return value.to_owned();
    };
    let authority_start = scheme_end + 3;
    let authority_end = value[authority_start..]
        .find(['/', '?', '#'])
        .map_or(value.len(), |offset| authority_start + offset);
    let authority = &value[authority_start..authority_end];
    let authority = match authority.rsplit_once('@') {
        Some((userinfo, host)) => match userinfo.split_once(':') {
            Some((user, _)) => format!("{user}:{REDACTED}@{host}"),
            None => authority.to_owned(),
        },
        None => authority.to_owned(),
    };
    let rest = &value[authority_end..];
    let rest = match rest.split_once('?') {
        Some((path, query)) => {
            let (query, fragment) = match query.split_once('#') {
                Some((query, fragment)) => (query, Some(fragment)),
                None => (query, None),
            };
            let query = query
                .split('&')
                .map(|pair| match pair.split_once('=') {
                    Some((key, _)) if is_secret_name(key) => format!("{key}={REDACTED}"),
                    _ => pair.to_owned(),
                })
                .collect::<Vec<_>>()
                .join("&");
            match fragment {
                Some(fragment) => format!("{path}?{query}#{fragment}"),
                None => format!("{path}?{query}"),
            }
        }
        None => rest.to_owned(),
    };
    format!("{}{authority}{rest}", &value[..authority_start])
}

/// Join process arguments, masking values of secret-looking flags, `NAME=value` pairs,
/// and URL credentials. Errs toward over-redaction.
pub fn redact_command_line(args: &[String]) -> String {
    let mut redacted = Vec::with_capacity(args.len());
    let mut mask_next = false;
    for arg in args {
        if mask_next && !arg.starts_with('-') {
            redacted.push(REDACTED.to_owned());
            mask_next = false;
            continue;
        }
        mask_next = false;
        match arg.split_once('=') {
            Some((name, _)) if !name.contains("://") && is_secret_name(name) => {
                redacted.push(format!("{name}={REDACTED}"));
            }
            Some(_) => redacted.push(redact_url_credentials(arg)),
            None if arg.starts_with('-') && is_secret_name(arg) => {
                redacted.push(arg.clone());
                mask_next = true;
            }
            None => redacted.push(redact_url_credentials(arg)),
        }
    }
    redacted.join(" ")
}

fn memory_delta_mb_per_minute(samples: &VecDeque<TelemetrySample>) -> Option<f64> {
    let first = samples.front()?;
    let last = samples.back()?;
    let elapsed_ms = last
        .timestamp_unix_ms
        .saturating_sub(first.timestamp_unix_ms);
    if elapsed_ms == 0 || samples.len() < 2 {
        return None;
    }

    let delta_bytes = last.memory_used_bytes as i128 - first.memory_used_bytes as i128;
    Some(delta_bytes as f64 / (1024.0 * 1024.0) / (elapsed_ms as f64 / 60_000.0))
}

pub async fn run_sampler(
    provider: Arc<dyn TelemetryProvider>,
    history: Arc<RwLock<SampleHistory>>,
    interval: Duration,
) {
    let mut ticker = tokio::time::interval(interval);
    tracing::info!(
        interval_seconds = interval.as_secs(),
        capacity = DEFAULT_HISTORY_CAPACITY,
        "Started telemetry sampler"
    );
    loop {
        ticker.tick().await;
        let sampling_provider = Arc::clone(&provider);
        let sample = match tokio::task::spawn_blocking(move || sampling_provider.sample()).await {
            Ok(Ok(sample)) => sample,
            Ok(Err(error)) => {
                tracing::warn!(%error, "Could not collect telemetry sample");
                continue;
            }
            Err(error) => {
                tracing::warn!(%error, "Could not collect telemetry sample");
                continue;
            }
        };
        match history.write() {
            Ok(mut history) => history.push(sample),
            Err(error) => {
                tracing::error!(%error, "Telemetry history lock is poisoned; stopping sampler");
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ProcessInfo, ProcessSnapshot, ProcessSort, SampleHistory, TelemetrySample, rank_processes,
        redact_command_line, sensor_reading,
    };

    fn sample(timestamp: u64, cpu: f64, memory: u64) -> TelemetrySample {
        TelemetrySample {
            timestamp_unix_ms: timestamp,
            cpu_usage_percent: cpu,
            memory_used_bytes: memory,
            memory_total_bytes: 100 * 1024 * 1024,
            swap_used_bytes: memory / 2,
            swap_total_bytes: 50 * 1024 * 1024,
        }
    }

    #[test]
    fn ring_buffer_evicts_oldest_samples_at_capacity() {
        let mut history = SampleHistory::new(2);
        history.push(sample(1_000, 10.0, 100));
        history.push(sample(2_000, 20.0, 200));
        history.push(sample(3_000, 30.0, 300));

        let trends = history.trends();
        let samples = trends["samples"].as_array().expect("samples array");
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0]["timestamp_unix_ms"], 2_000);
        assert_eq!(samples[1]["timestamp_unix_ms"], 3_000);
    }

    #[test]
    fn trend_statistics_include_cpu_percentile_and_memory_delta() {
        let mut history = SampleHistory::new(10);
        for (index, cpu) in [1.0, 2.0, 3.0, 4.0, 100.0].into_iter().enumerate() {
            history.push(sample(
                index as u64 * 15_000,
                cpu,
                10 * 1024 * 1024 + index as u64 * 512 * 1024,
            ));
        }

        let trends = history.trends();
        assert_eq!(trends["summary"]["cpu_usage_percent"]["min"], 1.0);
        assert_eq!(trends["summary"]["cpu_usage_percent"]["max"], 100.0);
        assert_eq!(trends["summary"]["cpu_usage_percent"]["p95"], 100.0);
        assert_eq!(
            trends["summary"]["memory_used_bytes"]["delta_mb_per_minute"],
            2.0
        );
    }

    #[test]
    fn one_sample_reports_no_memory_delta() {
        let mut history = SampleHistory::new(2);
        history.push(sample(1_000, 20.0, 1_024));

        assert_eq!(
            history.trends()["summary"]["memory_used_bytes"]["delta_mb_per_minute"],
            serde_json::Value::Null
        );
    }

    #[test]
    fn trends_summary_omits_raw_samples() {
        let mut history = SampleHistory::new(4);
        history.push(sample(1_000, 10.0, 100));
        history.push(sample(2_000, 20.0, 200));

        let summary = history.trends_summary();
        assert!(summary.get("samples").is_none());
        assert_eq!(summary["sample_count"], 2);
        assert_eq!(summary["summary"]["cpu_usage_percent"]["max"], 20.0);
    }

    fn snapshot() -> ProcessSnapshot {
        let process = |pid, name: &str, cpu_usage_percent, memory_bytes, parent_pid| ProcessInfo {
            pid,
            name: name.to_owned(),
            cpu_usage_percent,
            memory_bytes,
            parent_pid,
        };
        ProcessSnapshot {
            logical_cpus: 8,
            processes: vec![
                process(1, "idle", 0.0, 10, None),
                process(2, "compiler", 400.0, 30, Some(1)),
                process(3, "browser", 80.0, 90, Some(42)),
            ],
        }
    }

    #[test]
    fn ranks_by_cpu_with_machine_normalized_usage() {
        let ranked = rank_processes(&snapshot(), 2, ProcessSort::Cpu, false);
        assert_eq!(ranked.len(), 2);
        assert_eq!(ranked[0]["name"], "compiler");
        assert_eq!(ranked[0]["cpu_usage_percent"], 400.0);
        assert_eq!(ranked[0]["cpu_percent_of_machine"], 50.0);
        assert_eq!(ranked[0]["parent_pid"], 1);
        assert_eq!(ranked[0]["parent_name"], "idle");
        assert_eq!(ranked[1]["name"], "browser");
        // A parent that has already exited keeps its PID but has no name.
        assert_eq!(ranked[1]["parent_pid"], 42);
        assert!(ranked[1]["parent_name"].is_null());
    }

    #[test]
    fn sensor_status_uses_critical_threshold_or_default() {
        let reading = sensor_reading("cpu", 92.04, Some(95.0), Some(100.0));
        assert_eq!(reading["temperature_celsius"], 92.0);
        assert_eq!(reading["status"], "hot");
        assert_eq!(
            sensor_reading("cpu", 101.0, None, Some(100.0))["status"],
            "critical"
        );
        assert_eq!(sensor_reading("nvme", 45.0, None, None)["status"], "normal");
        assert_eq!(sensor_reading("gpu", 91.0, None, None)["status"], "hot");
    }

    #[test]
    fn groups_processes_by_name_and_sums_usage() {
        let mut grouped = snapshot();
        grouped.processes.push(ProcessInfo {
            pid: 4,
            name: "browser".to_owned(),
            cpu_usage_percent: 40.0,
            memory_bytes: 60,
            parent_pid: Some(3),
        });
        let ranked = rank_processes(&grouped, 10, ProcessSort::Memory, true);
        assert_eq!(ranked[0]["name"], "browser");
        assert_eq!(ranked[0]["process_count"], 2);
        assert_eq!(ranked[0]["pids"], serde_json::json!([3, 4]));
        assert_eq!(ranked[0]["memory_bytes"], 150);
        assert_eq!(ranked[0]["cpu_usage_percent"], 120.0);
        assert_eq!(ranked[0]["cpu_percent_of_machine"], 15.0);
        assert!(ranked[0].get("pid").is_none());
    }

    #[test]
    fn ranks_by_memory() {
        let ranked = rank_processes(&snapshot(), 10, ProcessSort::Memory, false);
        let names: Vec<_> = ranked.iter().map(|entry| entry["name"].clone()).collect();
        assert_eq!(names, ["browser", "compiler", "idle"]);
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn redacts_secret_flags_env_pairs_and_url_credentials() {
        let line = redact_command_line(&args(&[
            "server",
            "--api-key=abc123",
            "--token",
            "t0ps3cret",
            "--port",
            "8080",
            "DB_PASSWORD=hunter2",
            "postgres://admin:pa55@db.local:5432/app?sslmode=require&access_token=xyz",
        ]));
        assert!(!line.contains("abc123"));
        assert!(!line.contains("t0ps3cret"));
        assert!(!line.contains("hunter2"));
        assert!(!line.contains("pa55"));
        assert!(!line.contains("xyz"));
        assert!(line.contains("--port 8080"));
        assert!(
            line.contains(
                "postgres://admin:***@db.local:5432/app?sslmode=require&access_token=***"
            )
        );
    }

    #[test]
    fn leaves_ordinary_arguments_untouched() {
        let original = args(&["node", "server.js", "--keyboard-layout", "us", "--verbose"]);
        assert_eq!(
            redact_command_line(&original),
            "node server.js --keyboard-layout us --verbose"
        );
    }

    #[test]
    fn secret_flag_followed_by_another_flag_masks_nothing_extra() {
        assert_eq!(
            redact_command_line(&args(&["app", "--no-auth", "--port", "80"])),
            "app --no-auth --port 80"
        );
    }
}
