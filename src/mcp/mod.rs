//! MCP server: stdio (`dermo_mcp` binary) and optional embedded Streamable HTTP in the GUI.
//!
//! Configure the CLI: `cargo run --bin dermo_mcp`. Embedded server: **Plugins → MCP server…**.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use crate::core::CanMessage;
use crate::core::dbc::{DbcFile, DbcSignal};
use crate::decode::SignalDecoder;
use crate::input::{self, FileLimitedResult, InputFormat};
use crate::savestate::Savestate;
use axum::Router;
use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use rmcp::handler::server::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{Implementation, ServerCapabilities, ServerInfo};
use schemars::JsonSchema;
use rmcp::{ServerHandler, ServiceExt, tool, tool_handler, tool_router};
use serde::Deserialize;
use serde::Serialize;

const LAYOUT_INI_PREVIEW_CHARS: usize = 4_096;

/// Live snapshot of the DERMO GUI session for the embedded MCP server (updated when CAN/DBC changes).
#[derive(Default)]
pub struct McpAppContext {
    pub can_path: Option<String>,
    pub messages: Vec<CanMessage>,
    pub dbc_path: Option<String>,
    pub dbc: Option<DbcFile>,
}

pub type McpAppContextHandle = Arc<Mutex<McpAppContext>>;

fn nonempty_opt(p: &Option<String>) -> Option<&str> {
    p.as_ref().map(|s| s.as_str()).filter(|s| !s.is_empty())
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SavestatePathArgs {
    #[schemars(description = "Absolute or relative path on disk.")]
    path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SummarizeDbcArgs {
    #[serde(default)]
    #[schemars(
        description = "Path to a DBC file. Omit or leave empty to use the DBC currently loaded in DERMO (embedded server only); standalone `dermo_mcp` requires a path."
    )]
    path: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CanSampleArgs {
    #[serde(default)]
    #[schemars(
        description = "Path to a CAN log (CSV, rlog, or Cabana). Omit or empty = use the log currently loaded in DERMO (embedded server only)."
    )]
    path: Option<String>,
    #[serde(default)]
    #[schemars(description = "Maximum frames to return (default 2000, hard cap 100000).")]
    max_messages: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DecodeSampleArgs {
    #[serde(default)]
    #[schemars(description = "Path to CAN log. Omit or empty = DERMO session (embedded only).")]
    can_log_path: Option<String>,
    #[serde(default)]
    #[schemars(description = "Path to DBC file. Omit or empty = DERMO session (embedded only).")]
    dbc_path: Option<String>,
    #[serde(default)]
    #[schemars(description = "Maximum frames to decode (default 500).")]
    max_messages: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SignalTimeseriesArgs {
    #[serde(default)]
    #[schemars(description = "Path to CAN log. Omit or empty = DERMO session (embedded only).")]
    can_log_path: Option<String>,
    #[serde(default)]
    #[schemars(description = "Path to DBC file. Omit or empty = DERMO session (embedded only).")]
    dbc_path: Option<String>,
    #[schemars(description = "DBC signal name (exact match).")]
    signal_name: String,
    #[serde(default)]
    #[schemars(description = "If set, only frames on this bus.")]
    bus: Option<u8>,
    #[serde(default)]
    #[schemars(description = "Max frames to scan (default 20000, cap 100000).")]
    max_messages: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct IdHistogramArgs {
    #[serde(default)]
    #[schemars(description = "Path to CAN log. Omit or empty = DERMO session (embedded only).")]
    path: Option<String>,
    #[serde(default)]
    #[schemars(description = "Max frames to count (default 50000).")]
    max_messages: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct LookupMessageArgs {
    #[serde(default)]
    #[schemars(description = "Path to DBC file. Omit or empty = DERMO session (embedded only).")]
    dbc_path: Option<String>,
    #[schemars(description = "CAN ID: decimal or hex with 0x prefix (e.g. 291 or 0x123).")]
    can_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct ValidatePathsArgs {
    #[schemars(description = "Filesystem paths to check.")]
    paths: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct FilterFramesArgs {
    #[serde(default)]
    #[schemars(description = "Path to CAN log. Omit or empty = DERMO session (embedded only).")]
    can_log_path: Option<String>,
    #[schemars(description = "CAN IDs to include (decimal).")]
    can_ids: Vec<u32>,
    #[serde(default)]
    #[schemars(description = "If set, only this bus.")]
    bus: Option<u8>,
    #[serde(default)]
    #[schemars(description = "Maximum matching frames to return (default 500).")]
    max_frames: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct SignalStatsArgs {
    #[serde(default)]
    #[schemars(description = "Path to CAN log. Omit or empty = DERMO session (embedded only).")]
    can_log_path: Option<String>,
    #[serde(default)]
    #[schemars(description = "Path to DBC file. Omit or empty = DERMO session (embedded only).")]
    dbc_path: Option<String>,
    #[schemars(description = "DBC signal name (exact match).")]
    signal_name: String,
    #[serde(default)]
    bus: Option<u8>,
    #[serde(default)]
    max_messages: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct CompareLogsArgs {
    #[schemars(description = "First CAN log path.")]
    path_a: String,
    #[schemars(description = "Second CAN log path.")]
    path_b: String,
    #[serde(default)]
    #[schemars(description = "Max frames sampled per file (default 50000).")]
    max_messages: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
struct DbcDiffArgs {
    #[schemars(description = "First DBC path.")]
    dbc_path_a: String,
    #[schemars(description = "Second DBC path.")]
    dbc_path_b: String,
}

#[derive(Serialize)]
struct SavestateOut {
    #[serde(flatten)]
    inner: Savestate,
    layout_ini_bytes: usize,
    layout_ini_truncated: bool,
}

fn read_savestate_json(path: &str) -> anyhow::Result<String> {
    let text = std::fs::read_to_string(path)?;
    let mut s: Savestate = serde_json::from_str(&text)?;
    let full_len = s.layout_ini.len();
    let truncated = full_len > LAYOUT_INI_PREVIEW_CHARS;
    if truncated {
        s.layout_ini = s.layout_ini.chars().take(LAYOUT_INI_PREVIEW_CHARS).collect::<String>()
            + "\n… [truncated for MCP; open file for full ImGui layout INI]";
    }
    let out = SavestateOut {
        layout_ini_bytes: full_len,
        layout_ini_truncated: truncated,
        inner: s,
    };
    Ok(serde_json::to_string_pretty(&out)?)
}

fn summarize_dbc_value(dbc: &DbcFile, data_source: &'static str) -> anyhow::Result<String> {
    #[derive(Serialize)]
    struct MsgOut {
        id: String,
        name: String,
        dlc: u8,
        signal_count: usize,
        signals: Vec<String>,
    }
    let mut messages: Vec<MsgOut> = Vec::with_capacity(dbc.messages.len());
    for m in &dbc.messages {
        let signals: Vec<String> = m.signals.iter().map(|s| s.name.clone()).collect();
        messages.push(MsgOut {
            id: format!("0x{:X}", m.id),
            name: m.name.clone(),
            dlc: m.size,
            signal_count: signals.len(),
            signals,
        });
    }
    #[derive(Serialize)]
    struct Out {
        data_source: &'static str,
        version: String,
        path: Option<String>,
        message_count: usize,
        value_table_count: usize,
        messages: Vec<MsgOut>,
    }
    let out = Out {
        data_source,
        version: dbc.version.clone(),
        path: dbc.file_path.clone(),
        message_count: dbc.messages.len(),
        value_table_count: dbc.value_tables.len(),
        messages,
    };
    Ok(serde_json::to_string_pretty(&out)?)
}

fn summarize_dbc_json(path: &str) -> anyhow::Result<String> {
    let dbc = DbcFile::load(path)?;
    summarize_dbc_value(&dbc, "file")
}

fn can_log_overview_data(
    path_display: String,
    format: &'static str,
    data_source: &'static str,
    messages: &[CanMessage],
    truncated: bool,
    total_in_file: Option<usize>,
) -> anyhow::Result<String> {
    let mut ids = HashSet::new();
    for m in messages {
        ids.insert(m.id);
    }
    let time_first = messages.first().map(|m| m.timestamp);
    let time_last = messages.last().map(|m| m.timestamp);

    #[derive(Serialize)]
    struct Out {
        data_source: &'static str,
        path: String,
        format: &'static str,
        returned_frames: usize,
        truncated: bool,
        total_frames_in_file: Option<usize>,
        unique_can_ids: usize,
        time_first: Option<String>,
        time_last: Option<String>,
    }
    let out = Out {
        data_source,
        path: path_display,
        format,
        returned_frames: messages.len(),
        truncated,
        total_frames_in_file: total_in_file,
        unique_can_ids: ids.len(),
        time_first: time_first.map(|t| t.to_rfc3339()),
        time_last: time_last.map(|t| t.to_rfc3339()),
    };
    Ok(serde_json::to_string_pretty(&out)?)
}

fn decode_sample_from_loaded(
    messages: &[CanMessage],
    dbc: &DbcFile,
    data_source: &'static str,
) -> anyhow::Result<String> {
    let mut dec = SignalDecoder::new();
    dec.set_dbc(dbc.clone());

    #[derive(Serialize)]
    struct SigOut {
        name: String,
        physical_value: f64,
        raw_value: u64,
        unit: Option<String>,
    }
    #[derive(Serialize)]
    struct RowOut {
        timestamp: String,
        bus: u8,
        id: String,
        signals: Vec<SigOut>,
    }

    let mut rows = Vec::with_capacity(messages.len());
    for m in messages {
        let decoded = dec.decode_message(m);
        let signals: Vec<SigOut> = decoded
            .into_iter()
            .map(|s| SigOut {
                name: s.name,
                physical_value: s.physical_value,
                raw_value: s.raw_value,
                unit: s.unit,
            })
            .collect();
        rows.push(RowOut {
            timestamp: m.timestamp.to_rfc3339(),
            bus: m.bus,
            id: format!("0x{:X}", m.id),
            signals,
        });
    }

    #[derive(Serialize)]
    struct DecodeWrap {
        data_source: &'static str,
        rows: Vec<RowOut>,
    }
    Ok(serde_json::to_string_pretty(&DecodeWrap {
        data_source,
        rows,
    })?)
}

fn parse_can_id_str(s: &str) -> anyhow::Result<u32> {
    let s = s.trim();
    if s.is_empty() {
        anyhow::bail!("empty CAN id");
    }
    if let Some(rest) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u32::from_str_radix(rest, 16).map_err(|e| anyhow::anyhow!("invalid hex CAN id: {e}"))
    } else {
        s.parse::<u32>()
            .map_err(|e| anyhow::anyhow!("invalid decimal CAN id: {e}"))
    }
}

fn collect_signal_points_loaded(
    messages: &[CanMessage],
    log_truncated: bool,
    dbc: &DbcFile,
    signal_name: &str,
    bus: Option<u8>,
) -> anyhow::Result<(Vec<(String, f64, u64)>, bool)> {
    let mut dec = SignalDecoder::new();
    dec.set_dbc(dbc.clone());
    let mut points = Vec::new();
    for m in messages {
        if let Some(b) = bus {
            if m.bus != b {
                continue;
            }
        }
        for s in dec.decode_message(m) {
            if s.name == signal_name {
                points.push((s.timestamp.to_rfc3339(), s.physical_value, s.raw_value));
            }
        }
    }
    Ok((points, log_truncated))
}

fn resolve_can_messages(
    ctx: Option<&McpAppContextHandle>,
    path: Option<&str>,
    max: usize,
) -> anyhow::Result<(Vec<CanMessage>, bool, Option<usize>, String, &'static str, &'static str)> {
    let max = max.max(1);
    if let Some(p) = path.filter(|s| !s.is_empty()) {
        let FileLimitedResult {
            messages,
            truncated,
            total_in_file,
        } = input::load_file_limited(p, max)?;
        let header = std::fs::read(p).map(|mut v| {
            v.truncate(v.len().min(1024));
            v
        })?;
        let format = match input::detect_format(&header) {
            InputFormat::Csv => "csv",
            InputFormat::Rlog => "rlog_bz2",
            InputFormat::CabanaRlog => "cabana_rlog",
            InputFormat::Unknown => "unknown",
        };
        return Ok((
            messages,
            truncated,
            total_in_file,
            p.to_string(),
            format,
            "file",
        ));
    }
    let Some(c) = ctx else {
        anyhow::bail!(
            "Provide a CAN log path, or run the MCP server from DERMO (Plugins → MCP server) with a log loaded."
        );
    };
    let g = c
        .lock()
        .map_err(|_| anyhow::anyhow!("MCP session lock poisoned"))?;
    if g.messages.is_empty() {
        anyhow::bail!(
            "No CAN log loaded in DERMO. Open a log file first, or pass an explicit path."
        );
    }
    let total = g.messages.len();
    let take = total.min(max);
    let truncated = total > take;
    let messages = g.messages[..take].to_vec();
    let label = g
        .can_path
        .clone()
        .unwrap_or_else(|| "(DERMO in-memory log)".to_string());
    Ok((
        messages,
        truncated,
        Some(total),
        label,
        "dermo_session",
        "dermo_session",
    ))
}

fn resolve_dbc_optional(
    ctx: Option<&McpAppContextHandle>,
    path: Option<&str>,
) -> anyhow::Result<(DbcFile, &'static str)> {
    if let Some(p) = path.filter(|s| !s.is_empty()) {
        return DbcFile::load(p).map(|d| (d, "file"));
    }
    let Some(c) = ctx else {
        anyhow::bail!(
            "Provide dbc_path, or use DERMO's embedded MCP with a DBC loaded in the app."
        );
    };
    let g = c
        .lock()
        .map_err(|_| anyhow::anyhow!("MCP session lock poisoned"))?;
    let Some(dbc) = g.dbc.clone() else {
        anyhow::bail!("No DBC loaded in DERMO. Open a DBC file first, or pass an explicit dbc_path.");
    };
    Ok((dbc, "dermo_session"))
}

fn signal_timeseries_json(
    args: &SignalTimeseriesArgs,
    app_ctx: Option<&McpAppContextHandle>,
) -> anyhow::Result<String> {
    let max = args.max_messages.unwrap_or(20_000);
    let (messages, truncated, _, _, _, _) =
        resolve_can_messages(app_ctx, nonempty_opt(&args.can_log_path), max)?;
    let (dbc, _) = resolve_dbc_optional(app_ctx, nonempty_opt(&args.dbc_path))?;
    let (points, _) = collect_signal_points_loaded(
        &messages,
        truncated,
        &dbc,
        &args.signal_name,
        args.bus,
    )?;
    #[derive(Serialize)]
    struct Pt {
        timestamp: String,
        physical_value: f64,
        raw_value: u64,
    }
    #[derive(Serialize)]
    struct Out {
        signal: String,
        sample_count: usize,
        truncated_log: bool,
        series: Vec<Pt>,
    }
    let series: Vec<Pt> = points
        .into_iter()
        .map(|(timestamp, physical_value, raw_value)| Pt {
            timestamp,
            physical_value,
            raw_value,
        })
        .collect();
    let out = Out {
        signal: args.signal_name.clone(),
        sample_count: series.len(),
        truncated_log: truncated,
        series,
    };
    Ok(serde_json::to_string_pretty(&out)?)
}

fn signal_stats_json(
    args: &SignalStatsArgs,
    app_ctx: Option<&McpAppContextHandle>,
) -> anyhow::Result<String> {
    let max = args.max_messages.unwrap_or(20_000);
    let (messages, log_truncated, _, _, _, _) =
        resolve_can_messages(app_ctx, nonempty_opt(&args.can_log_path), max)?;
    let (dbc, _) = resolve_dbc_optional(app_ctx, nonempty_opt(&args.dbc_path))?;
    let (points, truncated) = collect_signal_points_loaded(
        &messages,
        log_truncated,
        &dbc,
        &args.signal_name,
        args.bus,
    )?;
    let values: Vec<f64> = points.iter().map(|(_, phys, _)| *phys).collect();
    let (min, max, mean, stdev) = stats_f64(&values);
    #[derive(Serialize)]
    struct Out {
        signal: String,
        count: usize,
        truncated_log: bool,
        min: f64,
        max: f64,
        mean: f64,
        stdev: f64,
    }
    let out = Out {
        signal: args.signal_name.clone(),
        count: values.len(),
        truncated_log: truncated,
        min,
        max,
        mean,
        stdev,
    };
    Ok(serde_json::to_string_pretty(&out)?)
}

fn stats_f64(values: &[f64]) -> (f64, f64, f64, f64) {
    if values.is_empty() {
        return (f64::NAN, f64::NAN, f64::NAN, f64::NAN);
    }
    let mut min = f64::INFINITY;
    let mut max = f64::NEG_INFINITY;
    let mut sum = 0.0;
    for v in values {
        min = min.min(*v);
        max = max.max(*v);
        sum += *v;
    }
    let mean = sum / values.len() as f64;
    let stdev = if values.len() < 2 {
        0.0
    } else {
        let var: f64 = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (values.len() - 1) as f64;
        var.sqrt()
    };
    (min, max, mean, stdev)
}

fn id_histogram_json(
    path: Option<&str>,
    app_ctx: Option<&McpAppContextHandle>,
    max_messages: usize,
) -> anyhow::Result<String> {
    let max_messages = max_messages.clamp(1, 100_000);
    let (messages, truncated, total_in_file, path_display, _, data_source) =
        resolve_can_messages(app_ctx, path, max_messages)?;
    let mut counts: HashMap<(u32, u8), usize> = HashMap::new();
    for m in &messages {
        *counts.entry((m.id, m.bus)).or_insert(0) += 1;
    }
    let time_span_s = match (messages.first(), messages.last()) {
        (Some(a), Some(b)) => (b.timestamp - a.timestamp).num_milliseconds() as f64 / 1000.0,
        _ => 0.0,
    };
    #[derive(Serialize)]
    struct Row {
        id_hex: String,
        id: u32,
        bus: u8,
        frame_count: usize,
        approx_hz: f64,
    }
    let mut rows: Vec<Row> = counts
        .into_iter()
        .map(|((id, bus), frame_count)| {
            let approx_hz = if time_span_s > 0.0 {
                frame_count as f64 / time_span_s
            } else {
                0.0
            };
            Row {
                id_hex: format!("0x{:X}", id),
                id,
                bus,
                frame_count,
                approx_hz,
            }
        })
        .collect();
    rows.sort_by(|a, b| b.frame_count.cmp(&a.frame_count));
    #[derive(Serialize)]
    struct Out {
        data_source: &'static str,
        path: String,
        frames_sampled: usize,
        truncated: bool,
        total_frames_in_file: Option<usize>,
        time_span_seconds: f64,
        unique_id_bus_pairs: usize,
        by_id_bus: Vec<Row>,
    }
    let out = Out {
        data_source,
        path: path_display,
        frames_sampled: messages.len(),
        truncated,
        total_frames_in_file: total_in_file,
        time_span_seconds: time_span_s,
        unique_id_bus_pairs: rows.len(),
        by_id_bus: rows,
    };
    Ok(serde_json::to_string_pretty(&out)?)
}

fn lookup_message_json(
    dbc_path: Option<&str>,
    app_ctx: Option<&McpAppContextHandle>,
    can_id: &str,
) -> anyhow::Result<String> {
    let id = parse_can_id_str(can_id)?;
    let (dbc, _) = resolve_dbc_optional(app_ctx, dbc_path)?;
    let Some(msg) = dbc.get_message(id) else {
        #[derive(Serialize)]
        struct Miss {
            found: bool,
            id_hex: String,
            id: u32,
        }
        return Ok(serde_json::to_string_pretty(&Miss {
            found: false,
            id_hex: format!("0x{:X}", id),
            id,
        })?);
    };
    #[derive(Serialize)]
    struct SigOut {
        name: String,
        start_bit: u8,
        bit_length: u8,
        byte_order: String,
        value_type: String,
        factor: f64,
        offset: f64,
        unit: Option<String>,
    }
    fn sig_out(s: &DbcSignal) -> SigOut {
        SigOut {
            name: s.name.clone(),
            start_bit: s.start_bit,
            bit_length: s.bit_length,
            byte_order: format!("{:?}", s.byte_order),
            value_type: format!("{:?}", s.value_type),
            factor: s.factor,
            offset: s.offset,
            unit: s.unit.clone(),
        }
    }
    #[derive(Serialize)]
    struct Out {
        found: bool,
        id_hex: String,
        id: u32,
        name: String,
        dlc: u8,
        signals: Vec<SigOut>,
    }
    let out = Out {
        found: true,
        id_hex: format!("0x{:X}", msg.id),
        id: msg.id,
        name: msg.name.clone(),
        dlc: msg.size,
        signals: msg.signals.iter().map(sig_out).collect(),
    };
    Ok(serde_json::to_string_pretty(&out)?)
}

fn validate_paths_json(paths: &[String]) -> anyhow::Result<String> {
    #[derive(Serialize)]
    struct Row {
        path: String,
        exists: bool,
        is_file: bool,
        size_bytes: Option<u64>,
        error: Option<String>,
        detected_log_format: Option<String>,
    }
    let mut rows = Vec::new();
    for p in paths {
        if p.is_empty() {
            continue;
        }
        match std::fs::metadata(p) {
            Ok(meta) => {
                let is_file = meta.is_file();
                let size = if is_file { Some(meta.len()) } else { None };
                let mut fmt = None;
                if is_file && meta.len() > 0 {
                    if let Ok(mut f) = std::fs::File::open(p) {
                        let mut header = vec![0u8; 1024];
                        if let Ok(n) = std::io::Read::read(&mut f, &mut header) {
                            header.truncate(n);
                            fmt = Some(
                                match input::detect_format(&header) {
                                    InputFormat::Csv => "csv",
                                    InputFormat::Rlog => "rlog_bz2",
                                    InputFormat::CabanaRlog => "cabana_rlog",
                                    InputFormat::Unknown => "unknown",
                                }
                                .to_string(),
                            );
                        }
                    }
                }
                rows.push(Row {
                    path: p.clone(),
                    exists: true,
                    is_file,
                    size_bytes: size,
                    error: None,
                    detected_log_format: fmt,
                });
            }
            Err(e) => rows.push(Row {
                path: p.clone(),
                exists: false,
                is_file: false,
                size_bytes: None,
                error: Some(e.to_string()),
                detected_log_format: None,
            }),
        }
    }
    Ok(serde_json::to_string_pretty(&rows)?)
}

fn filter_frames_json(
    can_log_path: Option<&str>,
    app_ctx: Option<&McpAppContextHandle>,
    can_ids: &[u32],
    bus: Option<u8>,
    max_frames: usize,
) -> anyhow::Result<String> {
    let max_frames = max_frames.clamp(1, 10_000);
    let id_set: HashSet<u32> = can_ids.iter().copied().collect();
    if id_set.is_empty() {
        anyhow::bail!("can_ids must not be empty");
    }
    let (messages, truncated, total_in_file, _, _, data_source) =
        resolve_can_messages(app_ctx, can_log_path, 100_000)?;
    #[derive(Serialize)]
    struct FrameOut {
        timestamp: String,
        bus: u8,
        id_hex: String,
        id: u32,
        data_hex: String,
    }
    let mut out_frames = Vec::new();
    for m in &messages {
        if !id_set.contains(&m.id) {
            continue;
        }
        if let Some(b) = bus {
            if m.bus != b {
                continue;
            }
        }
        let data_hex: String = m
            .data
            .as_slice()
            .iter()
            .map(|b| format!("{:02X}", b))
            .collect::<Vec<_>>()
            .join("");
        out_frames.push(FrameOut {
            timestamp: m.timestamp.to_rfc3339(),
            bus: m.bus,
            id_hex: format!("0x{:X}", m.id),
            id: m.id,
            data_hex,
        });
        if out_frames.len() >= max_frames {
            break;
        }
    }
    #[derive(Serialize)]
    struct Out {
        data_source: &'static str,
        matched_frames: usize,
        log_truncated_before_filter: bool,
        total_frames_in_file: Option<usize>,
        stopped_at_cap: bool,
        frames: Vec<FrameOut>,
    }
    let stopped_at_cap = out_frames.len() >= max_frames;
    let out = Out {
        data_source,
        matched_frames: out_frames.len(),
        log_truncated_before_filter: truncated,
        total_frames_in_file: total_in_file,
        stopped_at_cap,
        frames: out_frames,
    };
    Ok(serde_json::to_string_pretty(&out)?)
}

fn compare_logs_json(path_a: &str, path_b: &str, max_messages: usize) -> anyhow::Result<String> {
    let max_messages = max_messages.clamp(1, 100_000);
    let fa = input::load_file_limited(path_a, max_messages)?;
    let fb = input::load_file_limited(path_b, max_messages)?;
    let set_a: HashSet<(u32, u8)> = fa.messages.iter().map(|m| (m.id, m.bus)).collect();
    let set_b: HashSet<(u32, u8)> = fb.messages.iter().map(|m| (m.id, m.bus)).collect();
    let mut only_a: Vec<(u32, u8)> = set_a.difference(&set_b).copied().collect();
    let mut only_b: Vec<(u32, u8)> = set_b.difference(&set_a).copied().collect();
    let mut both: Vec<(u32, u8)> = set_a.intersection(&set_b).copied().collect();
    only_a.sort_by_key(|(id, bus)| (*id, *bus));
    only_b.sort_by_key(|(id, bus)| (*id, *bus));
    both.sort_by_key(|(id, bus)| (*id, *bus));
    #[derive(Serialize)]
    struct Key {
        id_hex: String,
        id: u32,
        bus: u8,
    }
    fn key_row((id, bus): (u32, u8)) -> Key {
        Key {
            id_hex: format!("0x{:X}", id),
            id,
            bus,
        }
    }
    #[derive(Serialize)]
    struct Out {
        path_a: String,
        path_b: String,
        truncated_a: bool,
        truncated_b: bool,
        frames_sampled_a: usize,
        frames_sampled_b: usize,
        total_frames_a: Option<usize>,
        total_frames_b: Option<usize>,
        unique_keys_only_in_a: usize,
        unique_keys_only_in_b: usize,
        unique_keys_in_both: usize,
        only_in_a: Vec<Key>,
        only_in_b: Vec<Key>,
        in_both: Vec<Key>,
    }
    let out = Out {
        path_a: path_a.to_string(),
        path_b: path_b.to_string(),
        truncated_a: fa.truncated,
        truncated_b: fb.truncated,
        frames_sampled_a: fa.messages.len(),
        frames_sampled_b: fb.messages.len(),
        total_frames_a: fa.total_in_file,
        total_frames_b: fb.total_in_file,
        unique_keys_only_in_a: only_a.len(),
        unique_keys_only_in_b: only_b.len(),
        unique_keys_in_both: both.len(),
        only_in_a: only_a.into_iter().map(key_row).collect(),
        only_in_b: only_b.into_iter().map(key_row).collect(),
        in_both: both.into_iter().map(key_row).collect(),
    };
    Ok(serde_json::to_string_pretty(&out)?)
}

fn dbc_diff_json(a: &str, b: &str) -> anyhow::Result<String> {
    let da = DbcFile::load(a)?;
    let db = DbcFile::load(b)?;
    let ids_a: HashSet<u32> = da.messages.iter().map(|m| m.id).collect();
    let ids_b: HashSet<u32> = db.messages.iter().map(|m| m.id).collect();
    let only_ids_a: Vec<u32> = ids_a.difference(&ids_b).copied().collect();
    let only_ids_b: Vec<u32> = ids_b.difference(&ids_a).copied().collect();
    let mut common: Vec<u32> = ids_a.intersection(&ids_b).copied().collect();
    common.sort_unstable();
    #[derive(Serialize)]
    struct IdName {
        id_hex: String,
        id: u32,
        name: String,
    }
    #[derive(Serialize)]
    struct SignalDiff {
        id_hex: String,
        id: u32,
        message_name: String,
        signals_only_in_first: Vec<String>,
        signals_only_in_second: Vec<String>,
        signals_in_both: usize,
    }
    let only_in_first: Vec<IdName> = only_ids_a
        .iter()
        .filter_map(|id| {
            da.get_message(*id).map(|m| IdName {
                id_hex: format!("0x{:X}", m.id),
                id: m.id,
                name: m.name.clone(),
            })
        })
        .collect();
    let only_in_second: Vec<IdName> = only_ids_b
        .iter()
        .filter_map(|id| {
            db.get_message(*id).map(|m| IdName {
                id_hex: format!("0x{:X}", m.id),
                id: m.id,
                name: m.name.clone(),
            })
        })
        .collect();
    let mut per_message: Vec<SignalDiff> = Vec::new();
    for id in common {
        let ma = da.get_message(id).unwrap();
        let mb = db.get_message(id).unwrap();
        let sa: HashSet<String> = ma.signals.iter().map(|s| s.name.clone()).collect();
        let sb: HashSet<String> = mb.signals.iter().map(|s| s.name.clone()).collect();
        let mut only_first: Vec<String> = sa.difference(&sb).cloned().collect();
        let mut only_second: Vec<String> = sb.difference(&sa).cloned().collect();
        only_first.sort();
        only_second.sort();
        if !only_first.is_empty() || !only_second.is_empty() || ma.name != mb.name {
            per_message.push(SignalDiff {
                id_hex: format!("0x{:X}", id),
                id,
                message_name: format!("{} vs {}", ma.name, mb.name),
                signals_only_in_first: only_first,
                signals_only_in_second: only_second,
                signals_in_both: sa.intersection(&sb).count(),
            });
        }
    }
    #[derive(Serialize)]
    struct Out {
        messages_only_in_first_dbc: Vec<IdName>,
        messages_only_in_second_dbc: Vec<IdName>,
        messages_with_signal_or_name_differences: Vec<SignalDiff>,
    }
    let out = Out {
        messages_only_in_first_dbc: only_in_first,
        messages_only_in_second_dbc: only_in_second,
        messages_with_signal_or_name_differences: per_message,
    };
    Ok(serde_json::to_string_pretty(&out)?)
}

fn can_log_overview_mcp(
    path: Option<&str>,
    app_ctx: Option<&McpAppContextHandle>,
    max_messages: usize,
) -> anyhow::Result<String> {
    let max_messages = max_messages.max(1);
    let (messages, truncated, total_in_file, path_display, format, data_source) =
        resolve_can_messages(app_ctx, path, max_messages)?;
    can_log_overview_data(
        path_display,
        format,
        data_source,
        &messages,
        truncated,
        total_in_file,
    )
}

fn decode_sample_mcp(
    args: &DecodeSampleArgs,
    app_ctx: Option<&McpAppContextHandle>,
) -> anyhow::Result<String> {
    let max = args.max_messages.unwrap_or(500).clamp(1, 10_000);
    let (messages, _, _, _, _, ds_can) =
        resolve_can_messages(app_ctx, nonempty_opt(&args.can_log_path), max)?;
    let (dbc, ds_dbc) = resolve_dbc_optional(app_ctx, nonempty_opt(&args.dbc_path))?;
    let data_source: &'static str = match (ds_can, ds_dbc) {
        ("dermo_session", "dermo_session") => "dermo_session",
        ("file", "file") => "file",
        _ => "mixed",
    };
    decode_sample_from_loaded(&messages, &dbc, data_source)
}

#[derive(Clone)]
pub struct DermoMcp {
    tool_router: ToolRouter<Self>,
    app_context: Option<McpAppContextHandle>,
}

#[tool_router]
impl DermoMcp {
    pub fn new() -> Self {
        Self {
            tool_router: Self::tool_router(),
            app_context: None,
        }
    }

    /// Embedded HTTP MCP: share the same snapshot the GUI uses (CAN frames + optional DBC in memory).
    pub fn with_app_context(ctx: McpAppContextHandle) -> Self {
        Self {
            tool_router: Self::tool_router(),
            app_context: Some(ctx),
        }
    }

    fn ctx(&self) -> Option<&McpAppContextHandle> {
        self.app_context.as_ref()
    }

    #[tool(
        name = "dermo_read_savestate",
        description = "Load a DERMO savestate JSON (File → Save Savestate). Returns CAN/DBC paths, chart signals, window flags, and a truncated ImGui layout INI when large.",
        annotations(title = "Read DERMO savestate", read_only_hint = true)
    )]
    async fn dermo_read_savestate(
        &self,
        Parameters(args): Parameters<SavestatePathArgs>,
    ) -> Result<String, String> {
        read_savestate_json(&args.path).map_err(|e| e.to_string())
    }

    #[tool(
        name = "dermo_summarize_dbc",
        description = "Parse a DBC file and list messages with CAN IDs and signal names (DERMO's built-in parser). Omit path to use the DBC currently loaded in DERMO when using the embedded server.",
        annotations(title = "Summarize DBC", read_only_hint = true)
    )]
    async fn dermo_summarize_dbc(
        &self,
        Parameters(args): Parameters<SummarizeDbcArgs>,
    ) -> Result<String, String> {
        if let Some(p) = nonempty_opt(&args.path) {
            summarize_dbc_json(p).map_err(|e| e.to_string())
        } else {
            let (dbc, src) = resolve_dbc_optional(self.ctx(), None).map_err(|e| e.to_string())?;
            let ds = if src == "dermo_session" {
                "dermo_session"
            } else {
                "file"
            };
            summarize_dbc_value(&dbc, ds).map_err(|e| e.to_string())
        }
    }

    #[tool(
        name = "dermo_can_log_overview",
        description = "Load up to N CAN frames from a log (CSV / rlog / Cabana), report format, time span, unique IDs, and whether more frames exist. Omit path to use the log currently loaded in DERMO (embedded server).",
        annotations(title = "CAN log overview", read_only_hint = true)
    )]
    async fn dermo_can_log_overview(
        &self,
        Parameters(args): Parameters<CanSampleArgs>,
    ) -> Result<String, String> {
        let max = args.max_messages.unwrap_or(2000);
        can_log_overview_mcp(nonempty_opt(&args.path), self.ctx(), max).map_err(|e| e.to_string())
    }

    #[tool(
        name = "dermo_decode_can_sample",
        description = "Decode up to N frames from a CAN log using a DBC (physical values via DERMO's decoder). Omit paths to use DERMO's current log and DBC (embedded server).",
        annotations(title = "Decode CAN sample", read_only_hint = true)
    )]
    async fn dermo_decode_can_sample(
        &self,
        Parameters(args): Parameters<DecodeSampleArgs>,
    ) -> Result<String, String> {
        decode_sample_mcp(&args, self.ctx()).map_err(|e| e.to_string())
    }

    #[tool(
        name = "dermo_signal_timeseries",
        description = "Extract (timestamp, physical, raw) samples for one DBC signal name over a bounded CAN log scan. Omit log/dbc paths to use DERMO's current session (embedded server).",
        annotations(title = "Signal timeseries", read_only_hint = true)
    )]
    async fn dermo_signal_timeseries(
        &self,
        Parameters(args): Parameters<SignalTimeseriesArgs>,
    ) -> Result<String, String> {
        signal_timeseries_json(&args, self.ctx()).map_err(|e| e.to_string())
    }

    #[tool(
        name = "dermo_id_histogram",
        description = "Count frames per (CAN ID, bus) over a bounded sample; includes approximate Hz using log time span. Omit path to use DERMO's current log (embedded server).",
        annotations(title = "ID histogram", read_only_hint = true)
    )]
    async fn dermo_id_histogram(
        &self,
        Parameters(args): Parameters<IdHistogramArgs>,
    ) -> Result<String, String> {
        let max = args.max_messages.unwrap_or(50_000);
        id_histogram_json(nonempty_opt(&args.path), self.ctx(), max).map_err(|e| e.to_string())
    }

    #[tool(
        name = "dermo_lookup_message",
        description = "Look up one CAN ID in a DBC: message name, DLC, and signal definitions (no log required). Omit dbc_path to use the DBC loaded in DERMO (embedded server).",
        annotations(title = "Lookup DBC message", read_only_hint = true)
    )]
    async fn dermo_lookup_message(
        &self,
        Parameters(args): Parameters<LookupMessageArgs>,
    ) -> Result<String, String> {
        lookup_message_json(nonempty_opt(&args.dbc_path), self.ctx(), &args.can_id)
            .map_err(|e| e.to_string())
    }

    #[tool(
        name = "dermo_validate_paths",
        description = "Check paths exist; report size and detected CAN log format (header sniff) for files.",
        annotations(title = "Validate paths", read_only_hint = true)
    )]
    async fn dermo_validate_paths(
        &self,
        Parameters(args): Parameters<ValidatePathsArgs>,
    ) -> Result<String, String> {
        validate_paths_json(&args.paths).map_err(|e| e.to_string())
    }

    #[tool(
        name = "dermo_filter_frames",
        description = "Return raw frames (timestamp, bus, id, data hex) matching CAN IDs; caps output rows.",
        annotations(title = "Filter CAN frames", read_only_hint = true)
    )]
    async fn dermo_filter_frames(
        &self,
        Parameters(args): Parameters<FilterFramesArgs>,
    ) -> Result<String, String> {
        let max = args.max_frames.unwrap_or(500);
        filter_frames_json(
            nonempty_opt(&args.can_log_path),
            self.ctx(),
            &args.can_ids,
            args.bus,
            max,
        )
        .map_err(|e| e.to_string())
    }

    #[tool(
        name = "dermo_signal_stats",
        description = "Min, max, mean, sample stdev for one decoded signal over a bounded log scan. Omit paths to use DERMO's current session (embedded server).",
        annotations(title = "Signal statistics", read_only_hint = true)
    )]
    async fn dermo_signal_stats(
        &self,
        Parameters(args): Parameters<SignalStatsArgs>,
    ) -> Result<String, String> {
        signal_stats_json(&args, self.ctx()).map_err(|e| e.to_string())
    }

    #[tool(
        name = "dermo_compare_logs",
        description = "Compare two CAN logs (bounded sample each): unique (ID,bus) keys only in A, only in B, or both.",
        annotations(title = "Compare CAN logs", read_only_hint = true)
    )]
    async fn dermo_compare_logs(
        &self,
        Parameters(args): Parameters<CompareLogsArgs>,
    ) -> Result<String, String> {
        let max = args.max_messages.unwrap_or(50_000);
        compare_logs_json(&args.path_a, &args.path_b, max).map_err(|e| e.to_string())
    }

    #[tool(
        name = "dermo_dbc_diff",
        description = "Diff two DBCs: messages only in each file; for shared IDs, signal name differences.",
        annotations(title = "Diff DBC files", read_only_hint = true)
    )]
    async fn dermo_dbc_diff(
        &self,
        Parameters(args): Parameters<DbcDiffArgs>,
    ) -> Result<String, String> {
        dbc_diff_json(&args.dbc_path_a, &args.dbc_path_b).map_err(|e| e.to_string())
    }
}

#[tool_handler]
impl ServerHandler for DermoMcp {
    fn get_info(&self) -> ServerInfo {
        ServerInfo::new(
            ServerCapabilities::builder()
                .enable_tools()
                .build(),
        )
        .with_instructions(
            "DERMO MCP exposes savestate JSON, DBC files, and CAN logs (CSV, rlog, Cabana). \
             When using the embedded HTTP server from the DERMO GUI (Plugins → MCP server), tools that take CAN log or DBC paths can omit those arguments to use the log and DBC currently loaded in the app. \
             Standalone `dermo_mcp` (stdio) requires explicit paths. \
             Large layout INI in savestates is truncated. rlog/cabana logs are fully loaded before truncation — avoid huge files for overview tools. \
             Tools include timeseries, ID histogram, DBC lookup/diff, path validation, frame filter, signal stats, and log comparison.",
        )
        .with_server_info(Implementation::new(
            "dermo-mcp",
            env!("CARGO_PKG_VERSION"),
        ))
    }
}

/// Run the MCP server on stdio (for CLI / Cursor subprocess).
pub async fn run_stdio_async() -> anyhow::Result<()> {
    let service = DermoMcp::new();
    let transport = rmcp::transport::stdio();
    let server = service.serve(transport).await?;
    server.waiting().await?;
    Ok(())
}

/// Run stdio MCP with tracing + tokio runtime (CLI entry).
pub fn run_stdio() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(run_stdio_async())
}

/// Embedded Streamable HTTP MCP (`/mcp`). `json_response`: true = `application/json` bodies; false = SSE (`text/event-stream`).
///
/// Binds `127.0.0.1:port`. Returns a token: call `.cancel()` to stop the server.
pub fn spawn_http_server(
    handle: &tokio::runtime::Handle,
    port: u16,
    json_response: bool,
    app_context: McpAppContextHandle,
) -> Result<CancellationToken, std::io::Error> {
    let ct = CancellationToken::new();
    let ct_shutdown = ct.clone();
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = handle.block_on(TcpListener::bind(addr))?;
    let _bound = listener.local_addr()?;

    let config = StreamableHttpServerConfig {
        stateful_mode: false,
        json_response,
        sse_keep_alive: None,
        cancellation_token: ct.child_token(),
        ..Default::default()
    };
    let service = StreamableHttpService::new(
        {
            let ctx = app_context.clone();
            move || Ok(DermoMcp::with_app_context(ctx.clone()))
        },
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let router = Router::new().nest_service("/mcp", service);

    handle.spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move { ct_shutdown.cancelled_owned().await })
            .await;
    });

    Ok(ct)
}
