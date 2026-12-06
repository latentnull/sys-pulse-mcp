//! Output schemas advertised for each tool (MCP `outputSchema`).
//!
//! Tools return dynamic JSON with compact and full variants, so each schema lists the
//! union of properties but only *requires* fields present in every successful variant.
//! Error results (`isError: true`) are exempt from output-schema validation in MCP.

use std::sync::Arc;

use rmcp::model::JsonObject;
use serde_json::{Value, json};

fn object(properties: Value, required: &[&str]) -> Arc<JsonObject> {
    let mut schema = JsonObject::new();
    schema.insert("type".to_owned(), json!("object"));
    schema.insert("properties".to_owned(), properties);
    schema.insert("required".to_owned(), json!(required));
    Arc::new(schema)
}

fn array_of(properties: Value, required: &[&str]) -> Value {
    json!({
        "type": "array",
        "items": {
            "type": "object",
            "properties": properties,
            "required": required,
        },
    })
}

const INTEGER: &str = "integer";
const NUMBER: &str = "number";

fn typed(kind: &str) -> Value {
    json!({ "type": kind })
}

fn nullable(kind: &str) -> Value {
    json!({ "type": [kind, "null"] })
}

pub fn system_overview() -> Arc<JsonObject> {
    object(
        json!({
            "cpu_count": typed(INTEGER),
            "cpu_usage_percent": typed(NUMBER),
            "memory_total_bytes": typed(INTEGER),
            "memory_available_bytes": typed(INTEGER),
            "os_name": typed("string"),
            "os_version": typed("string"),
            "os_long_version": typed("string"),
            "host_name": typed("string"),
            "uptime_seconds": typed(INTEGER),
        }),
        &[
            "cpu_count",
            "cpu_usage_percent",
            "memory_total_bytes",
            "memory_available_bytes",
            "uptime_seconds",
        ],
    )
}

pub fn disk_usage() -> Arc<JsonObject> {
    object(
        json!({
            "disks": array_of(
                json!({
                    "name": typed("string"),
                    "file_system": typed("string"),
                    "mount_point": typed("string"),
                    "total_space_bytes": typed(INTEGER),
                    "available_space_bytes": typed(INTEGER),
                }),
                &["mount_point", "total_space_bytes", "available_space_bytes"],
            ),
        }),
        &["disks"],
    )
}

pub fn top_processes() -> Arc<JsonObject> {
    object(
        json!({
            "sort": { "type": "string", "enum": ["cpu", "memory"] },
            "group_by_name": typed("boolean"),
            "logical_cpus": typed(INTEGER),
            "metric": typed("string"),
            "returned_count": typed(INTEGER),
            "processes": array_of(
                json!({
                    "pid": typed(INTEGER),
                    "pids": { "type": "array", "items": typed(INTEGER) },
                    "process_count": typed(INTEGER),
                    "name": typed("string"),
                    "cpu_usage_percent": typed(NUMBER),
                    "cpu_percent_of_machine": typed(NUMBER),
                    "memory_bytes": typed(INTEGER),
                    "parent_pid": nullable(INTEGER),
                    "parent_name": nullable("string"),
                }),
                &["name"],
            ),
        }),
        &["sort", "processes"],
    )
}

pub fn port_check() -> Arc<JsonObject> {
    object(
        json!({
            "listening_port_count": typed(INTEGER),
            "truncated": typed("boolean"),
            "ports": array_of(
                json!({
                    "port": typed(INTEGER),
                    "listening": typed("boolean"),
                    "local_addresses": { "type": "array", "items": typed("string") },
                    "owners": { "type": "array", "items": { "type": "object" } },
                    "owner_pids": { "type": "array", "items": typed(INTEGER) },
                    "attribution_available": typed("boolean"),
                    "attribution_note": nullable("string"),
                }),
                &["port", "listening", "attribution_available"],
            ),
        }),
        &["ports"],
    )
}

pub fn gpu_telemetry() -> Arc<JsonObject> {
    object(
        json!({
            "gpu_count": typed(INTEGER),
            "gpus": array_of(
                json!({
                    "index": typed(INTEGER),
                    "name": typed("string"),
                    "vram_total_bytes": typed(INTEGER),
                    "vram_used_bytes": typed(INTEGER),
                    "vram_free_bytes": typed(INTEGER),
                    "temperature_celsius": typed(INTEGER),
                    "gpu_utilization_percent": typed(INTEGER),
                    "memory_utilization_percent": typed(INTEGER),
                }),
                &["index", "name", "gpu_utilization_percent"],
            ),
        }),
        &["gpus"],
    )
}

fn repository_properties() -> Value {
    json!({
        "path": typed("string"),
        "branch": nullable("string"),
        "dirty_file_count": typed(INTEGER),
        "recent_commit": nullable("string"),
    })
}

pub fn repo_status() -> Arc<JsonObject> {
    object(
        repository_properties(),
        &["path", "branch", "dirty_file_count", "recent_commit"],
    )
}

pub fn workspace_pulse() -> Arc<JsonObject> {
    let mut properties = repository_properties();
    let extra = json!({
        "unpushed_commit_count": nullable(INTEGER),
        "upstream_status": { "type": "string", "enum": ["configured", "not_configured"] },
        "build_caches": {
            "type": "object",
            "additionalProperties": {
                "type": "object",
                "properties": {
                    "exists": typed("boolean"),
                    "size_bytes": typed(INTEGER),
                },
                "required": ["exists", "size_bytes"],
            },
        },
        "cache_count": typed(INTEGER),
        "cache_total_bytes": typed(INTEGER),
    });
    if let (Some(properties), Some(extra)) = (properties.as_object_mut(), extra.as_object()) {
        properties.extend(extra.clone());
    }
    object(
        properties,
        &[
            "path",
            "branch",
            "dirty_file_count",
            "unpushed_commit_count",
            "upstream_status",
            "cache_total_bytes",
        ],
    )
}

pub fn network_io() -> Arc<JsonObject> {
    object(
        json!({
            "window_ms": typed(INTEGER),
            "total_received_bytes_per_sec": typed(NUMBER),
            "total_transmitted_bytes_per_sec": typed(NUMBER),
            "active_interface_count": typed(INTEGER),
            "interfaces": array_of(
                json!({
                    "name": typed("string"),
                    "received_bytes_per_sec": typed(NUMBER),
                    "transmitted_bytes_per_sec": typed(NUMBER),
                    "total_received_bytes": typed(INTEGER),
                    "total_transmitted_bytes": typed(INTEGER),
                }),
                &["name", "received_bytes_per_sec", "transmitted_bytes_per_sec"],
            ),
        }),
        &[
            "window_ms",
            "total_received_bytes_per_sec",
            "total_transmitted_bytes_per_sec",
        ],
    )
}

pub fn disk_io() -> Arc<JsonObject> {
    object(
        json!({
            "window_ms": typed(INTEGER),
            "total_read_bytes_per_sec": typed(NUMBER),
            "total_written_bytes_per_sec": typed(NUMBER),
            "disks": array_of(
                json!({
                    "name": typed("string"),
                    "mount_point": typed("string"),
                    "read_bytes_per_sec": typed(NUMBER),
                    "written_bytes_per_sec": typed(NUMBER),
                    "total_read_bytes": typed(INTEGER),
                    "total_written_bytes": typed(INTEGER),
                }),
                &["mount_point", "read_bytes_per_sec", "written_bytes_per_sec"],
            ),
        }),
        &[
            "window_ms",
            "total_read_bytes_per_sec",
            "total_written_bytes_per_sec",
        ],
    )
}

pub fn sensors() -> Arc<JsonObject> {
    let reading = json!({
        "type": ["object", "null"],
        "properties": {
            "label": typed("string"),
            "temperature_celsius": typed(NUMBER),
            "max_celsius": nullable(NUMBER),
            "critical_celsius": nullable(NUMBER),
            "status": { "type": "string", "enum": ["normal", "hot", "critical"] },
        },
    });
    object(
        json!({
            "sensor_count": typed(INTEGER),
            "hottest": reading,
            "sensors": array_of(
                json!({
                    "label": typed("string"),
                    "temperature_celsius": typed(NUMBER),
                    "max_celsius": nullable(NUMBER),
                    "critical_celsius": nullable(NUMBER),
                    "status": { "type": "string", "enum": ["normal", "hot", "critical"] },
                }),
                &["label", "temperature_celsius", "status"],
            ),
        }),
        &["sensor_count", "hottest"],
    )
}

pub fn file_locks() -> Arc<JsonObject> {
    object(
        json!({
            "path": typed("string"),
            "holder_count": typed(INTEGER),
            "truncated": typed("boolean"),
            "files_checked": typed(INTEGER),
            "inaccessible_process_count": typed(INTEGER),
            "holders": array_of(
                json!({
                    "pid": typed(INTEGER),
                    "name": typed("string"),
                    "kind": typed("string"),
                    "service_name": nullable("string"),
                    "open_file_count": typed(INTEGER),
                    "working_directory_inside": typed("boolean"),
                }),
                &["pid", "name", "kind"],
            ),
        }),
        &["path", "holder_count", "holders", "truncated"],
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_schema_is_an_object_with_required_properties_declared() {
        for schema in [
            super::system_overview(),
            super::disk_usage(),
            super::top_processes(),
            super::port_check(),
            super::gpu_telemetry(),
            super::repo_status(),
            super::workspace_pulse(),
            super::network_io(),
            super::disk_io(),
            super::sensors(),
            super::file_locks(),
        ] {
            assert_eq!(schema["type"], "object");
            let properties = schema["properties"].as_object().expect("properties");
            for required in schema["required"].as_array().expect("required") {
                let name = required.as_str().expect("required name");
                assert!(
                    properties.contains_key(name),
                    "{name} is required but undeclared"
                );
            }
        }
    }
}
