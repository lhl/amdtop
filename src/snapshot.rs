//! One-shot output for scripts: `--json` and `--print`.
//!
//! `docs/SNAPSHOT.md` documents the JSON. Changing or removing a field needs a
//! new `SCHEMA_VERSION`; adding one does not.

use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::app::{self, App, GpuDevice, NpuTelemetry};
use crate::cli::SnapshotOptions;
use crate::clock::Utc;
use crate::processes::{Process, read_command};
use crate::units::{fmt_bytes, fmt_rate};

const SCHEMA_VERSION: u32 = 1;
const PRINTED_PROCESSES: usize = 20;

#[derive(Serialize)]
pub struct Snapshot {
    schema_version: u32,
    amdtop_version: &'static str,
    /// RFC 3339, UTC.
    timestamp: String,
    /// Measured time since the previous sample.
    interval_seconds: f64,
    cpu: Cpu,
    memory: Memory,
    swap: Swap,
    system_fan_rpm: Option<u32>,
    gpus: Vec<Gpu>,
    npu: Option<Npu>,
    /// Absent with `--no-processes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    processes: Option<Vec<ProcessRecord>>,
}

#[derive(Serialize)]
struct Cpu {
    model: String,
    utilization_percent: Option<f64>,
    /// Over 1, 5, and 15 minutes.
    load_average: Option<[f64; 3]>,
    frequency_mhz: Option<u32>,
    temperature_celsius: Option<i64>,
    power_watts: Option<u32>,
    cores: Vec<Core>,
}

#[derive(Serialize)]
struct Core {
    id: usize,
    utilization_percent: f64,
}

#[derive(Serialize)]
struct Memory {
    total_bytes: Option<u64>,
    available_bytes: Option<u64>,
    shared_bytes: Option<u64>,
    cached_bytes: Option<u64>,
    dirty_bytes: Option<u64>,
    pressure_some_avg10_percent: Option<f64>,
    tmpfs: Vec<TmpfsRecord>,
}

#[derive(Serialize)]
struct TmpfsRecord {
    path: &'static str,
    used_bytes: u64,
    total_bytes: u64,
}

#[derive(Serialize)]
struct Swap {
    total_bytes: Option<u64>,
    used_bytes: Option<u64>,
    backing: Option<&'static str>,
    zram_ram_bytes: Option<u64>,
    in_bytes_per_second: Option<u64>,
    out_bytes_per_second: Option<u64>,
}

#[derive(Clone, Copy, Serialize)]
struct Pool {
    used_bytes: u64,
    total_bytes: u64,
}

#[derive(Default, Serialize)]
struct Gpu {
    index: usize,
    pci: String,
    name: String,
    /// `active`, `sleeping`, or `unavailable`.
    state: &'static str,
    apu: Option<bool>,
    utilization_percent: Option<u16>,
    vram: Option<Pool>,
    gtt: Option<Pool>,
    temperature_celsius: Option<i64>,
    memory_temperature_celsius: Option<i64>,
    power_watts: Option<u32>,
    power_cap_watts: Option<u32>,
    core_clock_mhz: Option<u32>,
    memory_clock_mhz: Option<u32>,
    fan_rpm: Option<u32>,
    memory_controller_percent: Option<u16>,
    dram_read_bytes_per_second: Option<u64>,
    dram_write_bytes_per_second: Option<u64>,
}

#[derive(Serialize)]
struct Npu {
    name: String,
    pci: String,
    firmware_version: Option<String>,
    utilization_percent: Option<u64>,
    /// `fdinfo` or `gpu_metrics`.
    utilization_source: Option<&'static str>,
    clock_mhz: Option<u16>,
    power_watts: Option<f64>,
    /// `null` when contexts cannot be read, absent with `--no-processes`.
    #[serde(skip_serializing_if = "Option::is_none")]
    clients: Option<Option<Vec<NpuClient>>>,
}

#[derive(Serialize)]
struct NpuClient {
    pid: i32,
    name: String,
    contexts: usize,
    memory_bytes: Option<u64>,
    utilization_percent: Option<i64>,
}

#[derive(Serialize)]
struct ProcessRecord {
    pid: i32,
    name: String,
    rss_bytes: Option<u64>,
    swap_bytes: Option<u64>,
    rss_change_60s_bytes: Option<i64>,
    /// 100 is one logical CPU.
    cpu_percent: Option<f64>,
    gpus: Vec<ProcessGpu>,
    #[serde(flatten)]
    detail: Option<ProcessDetail>,
}

#[derive(Serialize)]
struct ProcessGpu {
    pci: String,
    vram_bytes: Option<u64>,
    gtt_bytes: Option<u64>,
    gtt_change_60s_bytes: Option<i64>,
    gfx_percent: Option<i64>,
    compute_percent: Option<i64>,
    dma_percent: Option<i64>,
}

#[derive(Serialize)]
struct ProcessDetail {
    uid: Option<u32>,
    threads: Option<u32>,
    command: Option<String>,
}

/// Sample and write snapshots. A reader that closes early is not an error.
pub fn run(options: &SnapshotOptions, output: &mut impl Write) -> io::Result<()> {
    let mut app = App::for_snapshot(options.all);
    let mut last = Instant::now();
    // Rates need two samples.
    app.sample(options.interval);
    for _ in 0..options.count {
        std::thread::sleep(options.interval.saturating_sub(last.elapsed()));
        let now = Instant::now();
        let elapsed = now.duration_since(last);
        last = now;
        app.sample(elapsed);
        let snapshot = Snapshot::new(&app, elapsed, options);
        let text = if options.json {
            snapshot.json()?
        } else {
            snapshot.text()
        };
        match output
            .write_all(text.as_bytes())
            .and_then(|()| output.flush())
        {
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => return Ok(()),
            result => result?,
        }
    }
    Ok(())
}

fn kib(value: u64) -> u64 {
    value.saturating_mul(1024)
}

fn signed_kib(value: i64) -> i64 {
    value.saturating_mul(1024)
}

/// Two decimals are plenty for percentages and seconds.
fn round(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

impl Snapshot {
    fn new(app: &App, interval: Duration, options: &SnapshotOptions) -> Self {
        let mem = &app.mem;
        let sensors = app.cpu_sensors();
        Self {
            schema_version: SCHEMA_VERSION,
            amdtop_version: env!("CARGO_PKG_VERSION"),
            timestamp: Utc::now().rfc3339(),
            interval_seconds: round(interval.as_secs_f64()),
            cpu: Cpu {
                model: app.cpu_model.clone(),
                utilization_percent: app.cpu.is_measured().then(|| round(app.cpu.cpu_percent)),
                load_average: mem.load,
                frequency_mhz: sensors.frequency_mhz,
                temperature_celsius: sensors.temperature_celsius,
                power_watts: sensors.power_watts,
                cores: app
                    .cpu
                    .cores
                    .iter()
                    .map(|core| Core {
                        id: core.id,
                        utilization_percent: round(core.percent),
                    })
                    .collect(),
            },
            memory: Memory {
                total_bytes: mem.mem_total_kb.map(kib),
                available_bytes: mem.mem_avail_kb.map(kib),
                shared_bytes: mem.shared_kb.map(kib),
                cached_bytes: mem.cached_kb.map(kib),
                dirty_bytes: mem.dirty_kb.map(kib),
                pressure_some_avg10_percent: mem.activity.pressure,
                tmpfs: mem
                    .activity
                    .tmpfs
                    .iter()
                    .map(|mount| TmpfsRecord {
                        path: mount.path,
                        used_bytes: mount.used_bytes,
                        total_bytes: mount.total_bytes,
                    })
                    .collect(),
            },
            swap: Swap {
                total_bytes: mem.swap_total_kb.map(kib),
                used_bytes: mem.swap_used_kb().map(kib),
                backing: mem.activity.swap_backing.map(|backing| backing.label()),
                zram_ram_bytes: mem.activity.zram_bytes,
                in_bytes_per_second: mem.activity.swap_rate.map(|rate| rate.incoming),
                out_bytes_per_second: mem.activity.swap_rate.map(|rate| rate.outgoing),
            },
            system_fan_rpm: app.system_fan_rpm,
            gpus: app
                .gpus
                .iter()
                .enumerate()
                .map(|(index, gpu)| Gpu::new(index, gpu))
                .collect(),
            npu: Npu::new(app, options.processes),
            processes: options.processes.then(|| {
                app.processes
                    .iter()
                    .map(|process| ProcessRecord::new(process, options.detail))
                    .collect()
            }),
        }
    }

    fn json(&self) -> io::Result<String> {
        Ok(serde_json::to_string(self)? + "\n")
    }
}

fn gpu_state(sleeping: bool, initialized: bool) -> &'static str {
    match (sleeping, initialized) {
        (true, _) => "sleeping",
        (false, true) => "active",
        (false, false) => "unavailable",
    }
}

impl Gpu {
    fn new(index: usize, gpu: &GpuDevice) -> Self {
        let sleeping = gpu.is_sleeping();
        let identity = Self {
            index,
            pci: gpu.device_path.pci.to_string(),
            name: gpu.device_path.device_name.clone(),
            state: gpu_state(sleeping, gpu.app.is_some()),
            apu: gpu.app.as_ref().map(|app| app.device_info.is_apu),
            ..Self::default()
        };
        // The last readings of a sleeping GPU are stale.
        let Some(app) = gpu.app.as_ref().filter(|_| !sleeping) else {
            return identity;
        };
        let stat = &app.stat;
        let sensors = stat.sensors.as_ref();
        let usage = &stat.vram_usage.0;
        let (reads, writes) = app::dram_bandwidth(app);
        // The driver reports decimal megabytes per second.
        let rate = |megabytes: u16| u64::from(megabytes) * 1_000_000;
        Self {
            utilization_percent: stat.activity.gfx,
            vram: Some(Pool {
                used_bytes: usage.vram.heap_usage,
                total_bytes: usage.vram.total_heap_size,
            }),
            gtt: Some(Pool {
                used_bytes: usage.gtt.heap_usage,
                total_bytes: usage.gtt.total_heap_size,
            }),
            temperature_celsius: sensors
                .and_then(|sensors| sensors.edge_temp.as_ref())
                .map(|temperature| temperature.current),
            memory_temperature_celsius: sensors
                .and_then(|sensors| sensors.memory_temp.as_ref())
                .map(|temperature| temperature.current),
            power_watts: sensors
                .and_then(|sensors| sensors.any_hwmon_power())
                .map(|power| power.value),
            power_cap_watts: sensors
                .and_then(|sensors| sensors.power_cap.as_ref())
                .and_then(|cap| app::effective_power_cap(cap.current, cap.default)),
            core_clock_mhz: sensors.and_then(|sensors| sensors.sclk),
            memory_clock_mhz: sensors.and_then(|sensors| sensors.mclk),
            fan_rpm: sensors.and_then(|sensors| sensors.fan_rpm),
            memory_controller_percent: app::supported_metric(stat.activity.umc),
            dram_read_bytes_per_second: reads.map(rate),
            dram_write_bytes_per_second: writes.map(rate),
            ..identity
        }
    }
}

impl Npu {
    fn new(app: &App, processes: bool) -> Option<Self> {
        let info = app.npu_info.as_ref()?;
        let utilization_source = match app.npu_telemetry {
            NpuTelemetry::Fdinfo => Some("fdinfo"),
            NpuTelemetry::Firmware => Some("gpu_metrics"),
            NpuTelemetry::Unavailable => None,
        };
        Some(Self {
            name: info.name.clone(),
            pci: info.bdf.clone(),
            firmware_version: info.fw_version.clone(),
            utilization_percent: utilization_source.map(|_| app.hist_npu.latest()),
            utilization_source,
            clock_mhz: app.npu_firmware.and_then(|firmware| firmware.clock_mhz),
            power_watts: app
                .npu_firmware
                .and_then(|firmware| firmware.power_w)
                .map(round),
            clients: processes.then(|| {
                if !info.fdinfo_supported || !app.npu_sampled() {
                    return None;
                }
                let clients = app
                    .active_apps()
                    .flat_map(|app| &app.stat.xdna_fdinfo.proc_usage)
                    .map(|client| NpuClient {
                        pid: client.pid,
                        name: client.name.clone(),
                        contexts: client.ids_count,
                        memory_bytes: (client.ids_count > 0)
                            .then(|| kib(client.usage.total_memory)),
                        utilization_percent: (info.engine_counter
                            && client.ids_count > 0
                            && app.npu_client_measured(client.pid))
                        .then_some(client.usage.npu.max(0)),
                    });
                Some(clients.collect())
            }),
        })
    }
}

impl ProcessRecord {
    fn new(process: &Process, detail: bool) -> Self {
        Self {
            pid: process.pid,
            name: process.name.clone(),
            rss_bytes: process.rss_kib.map(kib),
            swap_bytes: process.swap_kib.map(kib),
            rss_change_60s_bytes: process.rss_change_kib.map(signed_kib),
            cpu_percent: process.cpu_percent.map(round),
            gpus: process
                .gpus
                .iter()
                .map(|client| ProcessGpu {
                    pci: client.pci.clone(),
                    vram_bytes: client.vram_kib.map(kib),
                    gtt_bytes: client.gtt_kib.map(kib),
                    gtt_change_60s_bytes: client.gtt_change_kib.map(signed_kib),
                    gfx_percent: client.engines.map(|engines| engines.gfx),
                    compute_percent: client.engines.map(|engines| engines.compute),
                    dma_percent: client.engines.map(|engines| engines.dma),
                })
                .collect(),
            detail: detail.then(|| ProcessDetail {
                uid: process.uid,
                threads: process.threads,
                command: read_command(Path::new("/proc"), process.pid),
            }),
        }
    }
}

// ---------- text ----------

fn or_dash<T>(value: Option<T>, format: impl Fn(T) -> String) -> String {
    value.map_or_else(|| "—".into(), format)
}

/// Names and arguments can hold escape sequences.
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

impl Snapshot {
    fn text(&self) -> String {
        let mut lines = vec![
            format!("amdtop {}  {}", self.amdtop_version, self.timestamp),
            self.cpu_text(),
        ];
        lines.extend(self.memory_text());
        lines.extend(self.gpus.iter().map(Gpu::text));
        lines.extend(self.npu.as_ref().map(Npu::text));
        if let Some(processes) = &self.processes {
            lines.push(String::new());
            lines.extend(process_text(processes));
        }
        lines.join("\n") + "\n"
    }

    fn cpu_text(&self) -> String {
        let cpu = &self.cpu;
        let mut text = format!(
            "CPU   {}  {}  {}  load {}",
            or_dash(cpu.utilization_percent, |percent| format!("{percent:.0}%")),
            or_dash(cpu.temperature_celsius, |celsius| format!("{celsius}°C")),
            or_dash(cpu.power_watts, |watts| format!("{watts}W")),
            or_dash(cpu.load_average, |[one, five, fifteen]| format!(
                "{one:.2} {five:.2} {fifteen:.2}"
            )),
        );
        if let Some(rpm) = self.system_fan_rpm {
            let _ = write!(text, "  fan {rpm}RPM");
        }
        text
    }

    fn memory_text(&self) -> Vec<String> {
        let (memory, swap) = (&self.memory, &self.swap);
        let bytes = |value| or_dash(value, fmt_bytes);
        let used = memory
            .total_bytes
            .zip(memory.available_bytes)
            .map(|(total, available)| total.saturating_sub(available));
        let mut lines = vec![format!(
            "MEM   {} / {}  available {}  pressure 10s {}",
            bytes(used),
            bytes(memory.total_bytes),
            bytes(memory.available_bytes),
            or_dash(memory.pressure_some_avg10_percent, |percent| format!(
                "{percent:.1}%"
            )),
        )];
        let mut detail = format!(
            "      shared {}  cached {}  dirty {}",
            bytes(memory.shared_bytes),
            bytes(memory.cached_bytes),
            bytes(memory.dirty_bytes)
        );
        for mount in &memory.tmpfs {
            let _ = write!(
                detail,
                "  {} {}/{}",
                mount.path,
                fmt_bytes(mount.used_bytes),
                fmt_bytes(mount.total_bytes)
            );
        }
        lines.push(detail);
        if swap.total_bytes == Some(0) {
            lines.push("SWP   none".into());
            return lines;
        }
        let mut text = format!(
            "SWP   {} / {}  in {}  out {}",
            bytes(swap.used_bytes),
            bytes(swap.total_bytes),
            or_dash(swap.in_bytes_per_second, fmt_rate),
            or_dash(swap.out_bytes_per_second, fmt_rate)
        );
        if let Some(backing) = swap.backing {
            let ram = swap
                .zram_ram_bytes
                .map_or_else(String::new, |ram| format!(", {} RAM", fmt_bytes(ram)));
            let _ = write!(text, "  ({backing}{ram})");
        }
        lines.push(text);
        lines
    }
}

impl Gpu {
    fn text(&self) -> String {
        let mut text = format!("GPU{}  {}  {}", self.index, self.pci, self.name);
        if self.state != "active" {
            let _ = write!(text, "  {}", self.state);
            return text;
        }
        let _ = write!(
            text,
            "  {}",
            or_dash(self.utilization_percent, |percent| format!("{percent}%"))
        );
        for (label, pool) in [("VRAM", self.vram), ("GTT", self.gtt)] {
            if let Some(pool) = pool {
                let _ = write!(
                    text,
                    "  {label} {} / {}",
                    fmt_bytes(pool.used_bytes),
                    fmt_bytes(pool.total_bytes)
                );
            }
        }
        let extra = [
            self.temperature_celsius.map(|value| format!("{value}°C")),
            self.power_watts.map(|value| format!("{value}W")),
        ];
        for value in extra.into_iter().flatten() {
            let _ = write!(text, "  {value}");
        }
        text
    }
}

impl Npu {
    fn text(&self) -> String {
        let usage = self.utilization_percent.zip(self.utilization_source);
        let mut text = format!(
            "NPU   {}  {}  {}",
            self.pci,
            self.name,
            or_dash(usage, |(percent, source)| format!("{percent}% ({source})")),
        );
        if let Some(clients) = &self.clients {
            let count = or_dash(clients.as_ref(), |clients| clients.len().to_string());
            let _ = write!(text, "  clients {count}");
        }
        text
    }
}

/// One line per process, so RSS is counted once even with several GPUs.
fn process_text(processes: &[ProcessRecord]) -> Vec<String> {
    let mut sorted: Vec<_> = processes.iter().collect();
    sorted.sort_by_key(|process| (std::cmp::Reverse(process.rss_bytes), process.pid));
    let mut lines = vec![format!(
        "{:>7}  {:<15}  {:>7}  {:>7}  {:>7}  {:>7}  {:>5}  {:>5}",
        "PID", "NAME", "RSS", "SWAP", "VRAM", "GTT", "GFX%", "CPU%"
    )];
    for process in sorted.iter().take(PRINTED_PROCESSES) {
        let sum = |pick: fn(&ProcessGpu) -> Option<u64>| {
            (!process.gpus.is_empty())
                .then(|| process.gpus.iter().map(pick).sum::<Option<u64>>())
                .flatten()
        };
        let gfx = process.gpus.iter().filter_map(|gpu| gpu.gfx_percent).max();
        let name: String = printable(&process.name).chars().take(15).collect();
        lines.push(format!(
            "{:>7}  {name:<15}  {:>7}  {:>7}  {:>7}  {:>7}  {:>5}  {:>5}",
            process.pid,
            or_dash(process.rss_bytes, fmt_bytes),
            or_dash(process.swap_bytes, fmt_bytes),
            or_dash(sum(|gpu| gpu.vram_bytes), fmt_bytes),
            or_dash(sum(|gpu| gpu.gtt_bytes), fmt_bytes),
            or_dash(gfx, |percent| percent.to_string()),
            or_dash(process.cpu_percent, |percent| format!("{percent:.0}")),
        ));
        if let Some(detail) = &process.detail {
            lines.push(format!(
                "         uid {}  threads {}  {}",
                or_dash(detail.uid, |uid| uid.to_string()),
                or_dash(detail.threads, |threads| threads.to_string()),
                or_dash(detail.command.as_ref(), |command| printable(command)),
            ));
        }
    }
    let hidden = processes.len().saturating_sub(PRINTED_PROCESSES);
    if hidden > 0 {
        lines.push(format!("{hidden} more not shown; --json lists all"));
    }
    lines
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{Value, json};

    use super::{
        Core, Cpu, Gpu, Memory, Npu, NpuClient, Pool, ProcessDetail, ProcessGpu, ProcessRecord,
        Snapshot, Swap, TmpfsRecord, gpu_state,
    };
    use crate::app::{App, NpuInfo};
    use crate::cli::SnapshotOptions;
    use crate::processes::{GpuClient, Process};

    const GIB: u64 = 1 << 30;

    fn process(pid: i32, rss_bytes: Option<u64>, gpus: &[(&str, u64)]) -> ProcessRecord {
        ProcessRecord {
            pid,
            name: format!("process-{pid}"),
            rss_bytes,
            swap_bytes: Some(0),
            rss_change_60s_bytes: Some(-4096),
            cpu_percent: Some(12.5),
            gpus: gpus
                .iter()
                .map(|&(pci, gtt_bytes)| ProcessGpu {
                    pci: pci.into(),
                    vram_bytes: Some(GIB),
                    gtt_bytes: Some(gtt_bytes),
                    gtt_change_60s_bytes: None,
                    gfx_percent: Some(7),
                    compute_percent: Some(0),
                    dma_percent: Some(0),
                })
                .collect(),
            detail: None,
        }
    }

    /// An APU, a sleeping GPU, and a process that uses both.
    fn fixture() -> Snapshot {
        Snapshot {
            schema_version: 1,
            amdtop_version: "9.9.9",
            timestamp: "2026-01-02T03:04:05.678Z".into(),
            interval_seconds: 1.0,
            cpu: Cpu {
                model: "Test CPU".into(),
                utilization_percent: Some(25.0),
                load_average: Some([1.0, 2.0, 3.0]),
                frequency_mhz: Some(5000),
                temperature_celsius: Some(70),
                power_watts: Some(80),
                cores: vec![Core {
                    id: 0,
                    utilization_percent: 25.0,
                }],
            },
            memory: Memory {
                total_bytes: Some(128 * GIB),
                available_bytes: Some(28 * GIB),
                shared_bytes: Some(GIB),
                cached_bytes: Some(2 * GIB),
                dirty_bytes: Some(0),
                pressure_some_avg10_percent: Some(0.0),
                tmpfs: vec![TmpfsRecord {
                    path: "/tmp",
                    used_bytes: GIB,
                    total_bytes: 64 * GIB,
                }],
            },
            swap: Swap {
                total_bytes: Some(8 * GIB),
                used_bytes: Some(4 * GIB),
                backing: Some("zram"),
                zram_ram_bytes: Some(GIB),
                in_bytes_per_second: Some(0),
                out_bytes_per_second: Some(2048),
            },
            system_fan_rpm: Some(900),
            gpus: vec![
                Gpu {
                    index: 0,
                    pci: "0000:03:00.0".into(),
                    name: "Test APU".into(),
                    state: "active",
                    apu: Some(true),
                    utilization_percent: Some(50),
                    vram: Some(Pool {
                        used_bytes: GIB,
                        total_bytes: 2 * GIB,
                    }),
                    gtt: Some(Pool {
                        used_bytes: 3 * GIB,
                        total_bytes: 60 * GIB,
                    }),
                    temperature_celsius: Some(45),
                    power_watts: Some(80),
                    ..Gpu::default()
                },
                Gpu {
                    index: 1,
                    pci: "0000:83:00.0".into(),
                    name: "Test GPU".into(),
                    state: "sleeping",
                    ..Gpu::default()
                },
            ],
            npu: Some(Npu {
                name: "Test NPU".into(),
                pci: "0000:04:00.1".into(),
                firmware_version: None,
                utilization_percent: Some(12),
                utilization_source: Some("gpu_metrics"),
                clock_mhz: Some(1800),
                power_watts: Some(1.6),
                clients: Some(Some(vec![NpuClient {
                    pid: 5,
                    name: "npu-app".into(),
                    contexts: 2,
                    memory_bytes: Some(4096),
                    utilization_percent: None,
                }])),
            }),
            processes: Some(vec![process(
                10,
                Some(GIB),
                &[("0000:03:00.0", 2 * GIB), ("0000:83:00.0", 3 * GIB)],
            )]),
        }
    }

    fn parse(snapshot: &Snapshot) -> Value {
        let text = snapshot.json().expect("serialize");
        assert_eq!(text.matches('\n').count(), 1, "one object per line");
        serde_json::from_str(&text).expect("valid JSON")
    }

    /// Update `docs/SNAPSHOT.md` with this, and `SCHEMA_VERSION` if a field
    /// changes meaning or goes away.
    #[test]
    fn json_matches_schema_version_1() {
        let value = parse(&fixture());
        assert_eq!(
            value,
            json!({
                "schema_version": 1,
                "amdtop_version": "9.9.9",
                "timestamp": "2026-01-02T03:04:05.678Z",
                "interval_seconds": 1.0,
                "cpu": {
                    "model": "Test CPU",
                    "utilization_percent": 25.0,
                    "load_average": [1.0, 2.0, 3.0],
                    "frequency_mhz": 5000,
                    "temperature_celsius": 70,
                    "power_watts": 80,
                    "cores": [{"id": 0, "utilization_percent": 25.0}]
                },
                "memory": {
                    "total_bytes": 128 * GIB,
                    "available_bytes": 28 * GIB,
                    "shared_bytes": GIB,
                    "cached_bytes": 2 * GIB,
                    "dirty_bytes": 0,
                    "pressure_some_avg10_percent": 0.0,
                    "tmpfs": [{
                        "path": "/tmp", "used_bytes": GIB, "total_bytes": 64 * GIB
                    }]
                },
                "swap": {
                    "total_bytes": 8 * GIB,
                    "used_bytes": 4 * GIB,
                    "backing": "zram",
                    "zram_ram_bytes": GIB,
                    "in_bytes_per_second": 0,
                    "out_bytes_per_second": 2048
                },
                "system_fan_rpm": 900,
                "gpus": [
                    {
                        "index": 0,
                        "pci": "0000:03:00.0",
                        "name": "Test APU",
                        "state": "active",
                        "apu": true,
                        "utilization_percent": 50,
                        "vram": {"used_bytes": GIB, "total_bytes": 2 * GIB},
                        "gtt": {"used_bytes": 3 * GIB, "total_bytes": 60 * GIB},
                        "temperature_celsius": 45,
                        "memory_temperature_celsius": null,
                        "power_watts": 80,
                        "power_cap_watts": null,
                        "core_clock_mhz": null,
                        "memory_clock_mhz": null,
                        "fan_rpm": null,
                        "memory_controller_percent": null,
                        "dram_read_bytes_per_second": null,
                        "dram_write_bytes_per_second": null
                    },
                    {
                        "index": 1,
                        "pci": "0000:83:00.0",
                        "name": "Test GPU",
                        "state": "sleeping",
                        "apu": null,
                        "utilization_percent": null,
                        "vram": null,
                        "gtt": null,
                        "temperature_celsius": null,
                        "memory_temperature_celsius": null,
                        "power_watts": null,
                        "power_cap_watts": null,
                        "core_clock_mhz": null,
                        "memory_clock_mhz": null,
                        "fan_rpm": null,
                        "memory_controller_percent": null,
                        "dram_read_bytes_per_second": null,
                        "dram_write_bytes_per_second": null
                    }
                ],
                "npu": {
                    "name": "Test NPU",
                    "pci": "0000:04:00.1",
                    "firmware_version": null,
                    "utilization_percent": 12,
                    "utilization_source": "gpu_metrics",
                    "clock_mhz": 1800,
                    "power_watts": 1.6,
                    "clients": [{
                        "pid": 5,
                        "name": "npu-app",
                        "contexts": 2,
                        "memory_bytes": 4096,
                        "utilization_percent": null
                    }]
                },
                "processes": [{
                    "pid": 10,
                    "name": "process-10",
                    "rss_bytes": GIB,
                    "swap_bytes": 0,
                    "rss_change_60s_bytes": -4096,
                    "cpu_percent": 12.5,
                    "gpus": [
                        {
                            "pci": "0000:03:00.0",
                            "vram_bytes": GIB,
                            "gtt_bytes": 2 * GIB,
                            "gtt_change_60s_bytes": null,
                            "gfx_percent": 7,
                            "compute_percent": 0,
                            "dma_percent": 0
                        },
                        {
                            "pci": "0000:83:00.0",
                            "vram_bytes": GIB,
                            "gtt_bytes": 3 * GIB,
                            "gtt_change_60s_bytes": null,
                            "gfx_percent": 7,
                            "compute_percent": 0,
                            "dma_percent": 0
                        }
                    ]
                }]
            })
        );
    }

    #[test]
    fn processes_and_details_are_optional() {
        let mut snapshot = fixture();
        let record = &mut snapshot.processes.as_mut().expect("processes")[0];
        record.detail = Some(ProcessDetail {
            uid: Some(1000),
            threads: Some(4),
            command: None,
        });
        let value = parse(&snapshot);
        assert_eq!(value["processes"][0]["uid"], 1000);
        assert_eq!(value["processes"][0]["command"], Value::Null);

        snapshot.processes = None;
        assert!(parse(&snapshot).get("processes").is_none());
    }

    #[test]
    fn json_lists_every_process_and_text_says_how_many_are_hidden() {
        let mut snapshot = fixture();
        snapshot.processes = Some((1..=50).map(|pid| process(pid, None, &[])).collect());
        let listed = parse(&snapshot)["processes"].as_array().map(Vec::len);
        assert_eq!(listed, Some(50));
        assert!(
            snapshot
                .text()
                .ends_with("30 more not shown; --json lists all\n")
        );
    }

    #[test]
    fn text_shows_each_device_and_counts_rss_once() {
        let text = fixture().text();
        assert_eq!(
            text,
            "amdtop 9.9.9  2026-01-02T03:04:05.678Z\n\
             CPU   25%  70°C  80W  load 1.00 2.00 3.00  fan 900RPM\n\
             MEM   100.0G / 128.0G  available 28.0G  pressure 10s 0.0%\n      \
             shared 1.0G  cached 2.0G  dirty 0M  /tmp 1.0G/64.0G\n\
             SWP   4.0G / 8.0G  in 0K/s  out 2K/s  (zram, 1.0G RAM)\n\
             GPU0  0000:03:00.0  Test APU  50%  VRAM 1.0G / 2.0G  GTT 3.0G / 60.0G  45°C  80W\n\
             GPU1  0000:83:00.0  Test GPU  sleeping\n\
             NPU   0000:04:00.1  Test NPU  12% (gpu_metrics)  clients 1\n\n    \
             PID  NAME                 RSS     SWAP     VRAM      GTT   GFX%   CPU%\n     \
             10  process-10          1.0G       0M     2.0G     5.0G      7     12\n"
        );
    }

    #[test]
    fn text_has_no_terminal_escapes_or_line_breaks_from_processes() {
        let mut snapshot = fixture();
        let record = &mut snapshot.processes.as_mut().expect("processes")[0];
        record.name = "a\x1b[31mb".into();
        record.detail = Some(ProcessDetail {
            uid: None,
            threads: None,
            command: Some("x\ny\x07\u{9b}".into()),
        });
        let text = snapshot.text();
        assert!(text.contains("a?[31mb"), "{text}");
        assert!(text.contains("uid —  threads —  x?y??\n"), "{text}");
    }

    #[test]
    fn missing_devices_and_sensors_are_empty_or_null() {
        let options = SnapshotOptions {
            json: true,
            all: false,
            processes: true,
            detail: false,
            interval: Duration::from_secs(1),
            count: 1,
        };
        // Never sampled, so nothing is known yet.
        let app = App::without_devices(None);
        let snapshot = Snapshot::new(&app, Duration::from_millis(1234), &options);
        let value = parse(&snapshot);

        assert_eq!(value["interval_seconds"], 1.23);
        assert_eq!(value["gpus"], json!([]));
        assert_eq!(value["processes"], json!([]));
        for pointer in [
            "/npu",
            "/system_fan_rpm",
            "/cpu/utilization_percent",
            "/cpu/load_average",
            "/cpu/temperature_celsius",
            "/memory/total_bytes",
            "/memory/pressure_some_avg10_percent",
            "/swap/total_bytes",
            "/swap/in_bytes_per_second",
        ] {
            assert_eq!(value.pointer(pointer), Some(&Value::Null), "{pointer}");
        }
        let text = snapshot.text();
        assert!(text.contains("load —"), "{text}");
        assert!(text.contains("MEM   — / —"), "{text}");
    }

    #[test]
    fn no_processes_leaves_out_npu_clients() {
        let mut app = App::without_devices(None);
        app.npu_info = Some(NpuInfo {
            name: "Test NPU".into(),
            bdf: "0000:04:00.1".into(),
            fw_version: None,
            fdinfo_supported: true,
            engine_counter: true,
        });
        let mut options = SnapshotOptions {
            json: true,
            all: false,
            processes: false,
            detail: false,
            interval: Duration::from_secs(1),
            count: 1,
        };
        let snapshot = Snapshot::new(&app, Duration::from_secs(1), &options);
        let value = parse(&snapshot);
        assert_eq!(value["npu"]["name"], "Test NPU");
        assert!(value["npu"].get("clients").is_none());
        assert!(!snapshot.text().contains("clients"));

        // Unreadable clients are still reported as unknown.
        options.processes = true;
        let value = parse(&Snapshot::new(&app, Duration::from_secs(1), &options));
        assert_eq!(value["npu"].get("clients"), Some(&Value::Null));
    }

    #[test]
    fn unknown_readings_do_not_hide_known_ones() {
        let options = SnapshotOptions {
            json: true,
            all: false,
            processes: true,
            detail: false,
            interval: Duration::from_secs(1),
            count: 1,
        };
        let mut app = App::without_devices(None);
        app.mem.mem_total_kb = Some(2048);
        app.processes = vec![Process {
            pid: 10,
            name: "gpu-app".into(),
            gpus: vec![GpuClient::default()],
            ..Process::default()
        }];
        let snapshot = Snapshot::new(&app, Duration::from_secs(1), &options);
        let value = parse(&snapshot);
        assert_eq!(value["memory"]["total_bytes"], 2 << 20);
        assert_eq!(value["memory"]["available_bytes"], Value::Null);
        assert_eq!(value["cpu"]["load_average"], Value::Null);
        let gpu = &value["processes"][0]["gpus"][0];
        assert_eq!(gpu["vram_bytes"], Value::Null);
        assert_eq!(gpu["gtt_bytes"], Value::Null);
        assert_eq!(gpu["gfx_percent"], Value::Null);
    }

    #[test]
    fn a_sleeping_gpu_is_reported_even_if_it_was_active_before() {
        assert_eq!(gpu_state(true, true), "sleeping");
        assert_eq!(gpu_state(true, false), "sleeping");
        assert_eq!(gpu_state(false, true), "active");
        assert_eq!(gpu_state(false, false), "unavailable");
    }
}
