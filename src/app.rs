//! Application state: `libamdgpu_top` apps, samplers, history, and UI state.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::fd::AsRawFd;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use libamdgpu_top::AMDGPU::{ASIC_NAME, MetricsInfo};
use libamdgpu_top::app::{AppAmdgpuTop, AppOption};
use libamdgpu_top::xdna::XdnaProcUsage;
use libamdgpu_top::{DevicePath, GetNpuMetrics, stat};

use crate::clients;
use crate::config::{self, CollapseState};
use crate::cpu::{CpuSampler, SystemMem, cpu_model};
use crate::history::History;
use crate::processes::{Client, Column, Engines, GpuClient, Process, ProcessSampler};
use crate::scroll::Scroll;
use crate::system_fan::SystemFan;
use crate::theme::{DEFAULT_THEME, Theme, theme_dirs};

const HISTORY_CAPACITY: usize = 80;
const PROCESS_INDEX_REFRESH_SECS: u64 = 5;
const AMDGPU_DRIVER_PATH: &str = "/sys/bus/pci/drivers/amdgpu";

#[derive(PartialEq, Eq, Copy, Clone)]
pub enum Section {
    Cpu,
    Gpu,
    Npu,
    Processes,
}

impl Section {
    pub const ALL: [Section; 4] = [Section::Cpu, Section::Gpu, Section::Npu, Section::Processes];
}

pub struct GpuDevice {
    pub device_path: DevicePath,
    pub app: Option<AppAmdgpuTop>,
    pub hist_gpu: History,
    pub hist_mem: History,
    /// Processes with two readings, so their engine usage is known.
    measured_pids: HashSet<i32>,
    measured_npu_pids: HashSet<i32>,
}

impl GpuDevice {
    fn new(device_path: DevicePath, app: Option<AppAmdgpuTop>) -> Self {
        Self {
            device_path,
            app,
            hist_gpu: History::new(HISTORY_CAPACITY),
            hist_mem: History::new(HISTORY_CAPACITY),
            measured_pids: HashSet::new(),
            measured_npu_pids: HashSet::new(),
        }
    }

    pub fn is_sleeping(&self) -> bool {
        !self.device_path.check_if_device_is_active()
    }

    fn try_activate(&mut self) -> bool {
        let is_awake = self.device_path.check_if_device_is_active();
        let device_path = self.device_path.clone();
        activate_if_awake(&mut self.app, is_awake, || init_gpu(&device_path))
    }
}

pub struct App {
    pub gpus: Vec<GpuDevice>,
    pub cpu: CpuSampler,
    pub mem: SystemMem,
    pub processes: Vec<Process>,
    process_sampler: ProcessSampler,
    pub collapse: CollapseState,
    state_path: Option<PathBuf>,
    pub section: Section,
    /// Which of `Section::ALL` were on screen in the last frame.
    pub visible: [bool; 4],
    pub hist_cpu: History,
    pub hist_npu: History,
    pub hist_cores: HashMap<usize, History>, // by logical CPU ID
    pub npu_info: Option<NpuInfo>,
    pub npu_telemetry: NpuTelemetry,
    pub npu_firmware: Option<NpuFirmware>,
    pub has_npu: bool,
    pub theme: Theme,
    pub theme_name: String,
    pub themes: Vec<String>,
    pub block_style: usize,
    pub cpu_model: String,
    pub process_scroll: Scroll,
    pub show_help: bool,
    pub notice: Option<String>,
    /// Platform fan: APUs cool through the controller, not a GPU tachometer.
    system_fan: Option<SystemFan>,
    pub system_fan_rpm: Option<u32>,
    process_index_sender: Sender<Vec<DevicePath>>,
}

#[derive(Default)]
pub struct CpuSensors {
    pub frequency_mhz: Option<u32>,
    pub temperature_celsius: Option<i64>,
    pub power_watts: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct NpuInfo {
    pub name: String,
    pub bdf: String,
    pub fw_version: Option<String>,
    pub fdinfo_supported: bool,
    /// Whether the driver's fdinfo carries a busy-time counter that
    /// libamdgpu_top can parse. In-tree amdxdna (Linux 7.x) reports memory
    /// only; AMD's staging tree uses an engine key the parser does not know.
    pub engine_counter: bool,
}

/// Where the device-level NPU utilization comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NpuTelemetry {
    /// Sum of per-context `drm-engine-*` busy time from amdxdna fdinfo.
    Fdinfo,
    /// `average_ipu_activity` from the APU's `gpu_metrics` table.
    Firmware,
    Unavailable,
}

/// NPU clock and power from the APU's `gpu_metrics` table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NpuFirmware {
    pub clock_mhz: Option<u16>,
    pub power_w: Option<f64>,
}

impl NpuFirmware {
    /// `gpu_metrics` marks unsupported fields with `u16::MAX`.
    fn new(clock_mhz: u16, power_mw: u16) -> Self {
        Self {
            clock_mhz: Some(clock_mhz).filter(|&v| v != u16::MAX),
            power_w: Some(power_mw)
                .filter(|&v| v != u16::MAX)
                .map(|v| f64::from(v) / 1000.0),
        }
    }
}

struct DiscoveredDevices {
    gpus: Vec<GpuDevice>,
    process_device_paths: Vec<DevicePath>,
    npu_info: Option<NpuInfo>,
}

/// `libamdgpu_top` 0.11.5 divides Steam Deck activity by 100, but current
/// firmware already reports whole percent. The sysfs values are correct.
/// Limited to Van Gogh because Raven's `gpu_busy_percent` can stick at 100%.
fn corrected_activity(
    asic: ASIC_NAME,
    backend: stat::GpuActivity,
    read_sysfs: impl FnOnce() -> stat::GpuActivity,
) -> stat::GpuActivity {
    if asic != ASIC_NAME::CHIP_VANGOGH {
        return backend;
    }
    let sysfs = read_sysfs();
    stat::GpuActivity {
        gfx: sysfs.gfx.or(backend.gfx),
        umc: sysfs.umc.or(backend.umc),
        media: sysfs.media.or(backend.media),
    }
}

impl App {
    pub fn init() -> Self {
        let state_path = config::state_path();
        let state = state_path
            .as_deref()
            .and_then(|path| CollapseState::load_from(path).ok())
            .unwrap_or_default();
        Self::new(discover_devices(), state, state_path, &theme_dirs())
    }

    /// Leaves the user's settings and themes alone.
    pub fn for_snapshot(all_processes: bool) -> Self {
        let state = CollapseState {
            all_processes,
            ..CollapseState::default()
        };
        Self::new(discover_devices(), state, None, &[])
    }

    /// An app with no devices that does not touch the user's settings.
    #[cfg(test)]
    pub fn without_devices(state_path: Option<PathBuf>) -> Self {
        let devices = DiscoveredDevices {
            gpus: Vec::new(),
            process_device_paths: Vec::new(),
            npu_info: None,
        };
        Self::new(devices, CollapseState::default(), state_path, &[])
    }

    fn new(
        devices: DiscoveredDevices,
        collapse: CollapseState,
        state_path: Option<PathBuf>,
        theme_dirs: &[PathBuf],
    ) -> Self {
        let DiscoveredDevices {
            gpus,
            process_device_paths,
            npu_info,
        } = devices;
        let has_npu = npu_info.is_some();
        let process_index_sender = spawn_process_index_thread(process_device_paths);

        let theme_name = if collapse.theme.is_empty() {
            DEFAULT_THEME.to_string()
        } else {
            collapse.theme.clone()
        };
        let theme = Theme::load_from(&theme_name, theme_dirs);
        let block_style = collapse.block_style % crate::gauge::BLOCK_STYLES.len();

        Self {
            gpus,
            cpu: CpuSampler::default(),
            mem: SystemMem::default(),
            processes: Vec::new(),
            process_sampler: ProcessSampler::default(),
            collapse,
            state_path,
            section: Section::Gpu,
            visible: [true; 4],
            hist_cpu: History::new(HISTORY_CAPACITY),
            hist_npu: History::new(HISTORY_CAPACITY),
            hist_cores: HashMap::new(),
            npu_info,
            npu_telemetry: NpuTelemetry::Unavailable,
            npu_firmware: None,
            has_npu,
            theme,
            theme_name,
            themes: Theme::list_available_from(theme_dirs),
            block_style,
            cpu_model: cpu_model(),
            process_scroll: Scroll::default(),
            show_help: false,
            notice: None,
            system_fan: SystemFan::discover(),
            system_fan_rpm: None,
            process_index_sender,
        }
    }

    pub fn refresh_devices(&mut self) {
        let DiscoveredDevices {
            gpus,
            process_device_paths,
            npu_info,
        } = discover_devices();
        let previous_gpus = std::mem::take(&mut self.gpus);

        self.gpus = pair_by_key(
            gpus,
            previous_gpus,
            |gpu| {
                let device = &gpu.device_path;
                (device.pci, device.device_id, device.revision_id)
            },
            |gpu| {
                let device = &gpu.device_path;
                (device.pci, device.device_id, device.revision_id)
            },
        )
        .into_iter()
        .map(|(mut refreshed, previous)| {
            if let Some(previous) = previous {
                refreshed.hist_gpu = previous.hist_gpu;
                refreshed.hist_mem = previous.hist_mem;
            }
            refreshed
        })
        .collect();

        if !same_npu_device(self.npu_info.as_ref(), npu_info.as_ref()) {
            self.hist_npu = History::new(HISTORY_CAPACITY);
            self.npu_telemetry = NpuTelemetry::Unavailable;
            self.npu_firmware = None;
        }
        // A rebound or newly attached device can bring a different fan sensor.
        self.system_fan = SystemFan::discover();
        self.npu_info = npu_info;
        self.has_npu = self.npu_info.is_some();
        let _ = self.process_index_sender.send(process_device_paths);
    }

    pub fn cycle_theme(&mut self, forward: bool) {
        if self.themes.is_empty() {
            return;
        }
        let idx = self
            .themes
            .iter()
            .position(|t| t == &self.theme_name)
            .unwrap_or(0);
        let len = self.themes.len();
        let next = if forward {
            (idx + 1) % len
        } else {
            (idx + len - 1) % len
        };
        self.theme_name = self.themes[next].clone();
        self.theme = Theme::load(&self.theme_name);
        let theme = self.theme_name.clone();
        self.change_state(|state| state.theme.clone_from(&theme));
    }

    pub fn cycle_block(&mut self, forward: bool) {
        let len = crate::gauge::BLOCK_STYLES.len();
        self.block_style = if forward {
            (self.block_style + 1) % len
        } else {
            (self.block_style + len - 1) % len
        };
        let block_style = self.block_style;
        self.change_state(|state| state.block_style = block_style);
    }

    pub fn toggle_background(&mut self) {
        let transparent = !self.collapse.transparent;
        self.change_state(|state| state.transparent = transparent);
    }

    pub fn block_style_name(&self) -> &'static str {
        crate::gauge::block_style(self.block_style).name
    }

    /// The visible view's sort column and whether it is descending.
    pub fn process_sort(&self) -> (Column, bool) {
        let (key, desc) = if self.collapse.memory_columns {
            (
                self.collapse.memory_sort_key,
                self.collapse.memory_sort_desc,
            )
        } else {
            (
                self.collapse.process_sort_key,
                self.collapse.process_sort_desc,
            )
        };
        let column = self.process_columns().iter().find(|&&c| c as usize == key);
        column.map_or((Column::Gpu, false), |&column| (column, desc))
    }

    pub fn process_columns(&self) -> &'static [Column] {
        Column::view(self.collapse.memory_columns)
    }

    pub fn cycle_sort_key(&mut self, forward: bool) {
        let columns = self.process_columns();
        let (current, _) = self.process_sort();
        let index = columns.iter().position(|&c| c == current).unwrap_or(0);
        let step = if forward { 1 } else { columns.len() - 1 };
        let column = columns[(index + step) % columns.len()];
        self.save_sort(column, column.sorts_descending());
    }

    pub fn toggle_sort_dir(&mut self) {
        let (column, desc) = self.process_sort();
        self.save_sort(column, !desc);
    }

    fn save_sort(&mut self, column: Column, desc: bool) {
        self.process_scroll.home();
        let key = column as usize;
        if self.collapse.memory_columns {
            self.change_state(|state| {
                state.memory_sort_key = key;
                state.memory_sort_desc = desc;
            });
        } else {
            self.change_state(|state| {
                state.process_sort_key = key;
                state.process_sort_desc = desc;
            });
        }
    }

    pub fn toggle_memory_columns(&mut self) {
        let memory_columns = !self.collapse.memory_columns;
        self.process_scroll.home();
        self.change_state(|state| state.memory_columns = memory_columns);
    }

    pub fn toggle_all_processes(&mut self) {
        let all_processes = !self.collapse.all_processes;
        self.process_scroll.home();
        self.change_state(|state| state.all_processes = all_processes);
        self.sample_processes();
    }

    pub fn active_apps(&self) -> impl Iterator<Item = &AppAmdgpuTop> {
        self.gpus.iter().filter_map(|gpu| gpu.app.as_ref())
    }

    /// `libamdgpu_top` exposes CPU sensors only through an APU device.
    pub fn cpu_sensors(&self) -> CpuSensors {
        self.active_apps()
            .find(|app| app.device_info.is_apu)
            .and_then(|app| app.stat.sensors.as_ref())
            .map_or_else(CpuSensors::default, |sensors| CpuSensors {
                frequency_mhz: sensors
                    .all_cpu_core_freq_info
                    .iter()
                    .map(|core| core.cur)
                    .max()
                    .filter(|&mhz| mhz > 0),
                temperature_celsius: sensors.tctl.map(|millidegrees| millidegrees / 1000),
                power_watts: sensors.average_power.as_ref().map(|power| power.value),
            })
    }

    pub fn npu_clients(&self) -> impl Iterator<Item = NpuClient> {
        let engine_counter = self.npu_info.as_ref().is_some_and(|npu| npu.engine_counter);
        self.gpus.iter().flat_map(move |gpu| {
            let clients = gpu
                .app
                .iter()
                .flat_map(|app| &app.stat.xdna_fdinfo.proc_usage);
            clients.map(move |client| {
                let measured = gpu.measured_npu_pids.contains(&client.pid);
                NpuClient::new(client, measured, engine_counter)
            })
        })
    }

    /// The backend reads NPU fdinfo only through an active APU device.
    pub fn npu_sampled(&self) -> bool {
        self.active_apps().any(|app| app.xdna_device_path.is_some())
    }

    pub fn sample(&mut self, interval: Duration) {
        let mut device_activated = false;
        for gpu in &mut self.gpus {
            device_activated |= gpu.try_activate();
            if let Some(app) = gpu.app.as_mut() {
                refresh_clients(app);
                // No client IDs means that nothing could be read.
                let previous = (app.stat.fdinfo.proc_usage.iter())
                    .filter(|client| client.ids_count > 0)
                    .map(|client| client.pid)
                    .collect();
                let previous_npu = (app.stat.xdna_fdinfo.proc_usage.iter())
                    .filter(|client| client.ids_count > 0)
                    .map(|client| client.pid)
                    .collect();
                // The backend sets this only when it read fdinfo.
                app.stat.fdinfo.interval = Duration::ZERO;
                app.update(interval);
                if app.stat.fdinfo.interval > Duration::ZERO {
                    gpu.measured_pids = previous;
                    gpu.measured_npu_pids = previous_npu;
                }
                app.stat.activity = corrected_activity(
                    app.device_info.asic_name,
                    app.stat.activity.clone(),
                    || stat::GpuActivity::get_from_sysfs(&app.device_path.sysfs_path),
                );
            }
        }
        self.system_fan_rpm = self.system_fan.as_ref().and_then(SystemFan::read_rpm);
        send_process_targets_after_activation(&self.process_index_sender, device_activated, || {
            process_device_paths(&self.gpus)
        });
        self.sample_processes();
        self.cpu.tick();
        self.mem.tick();

        // CPU history
        self.hist_cpu.push(self.cpu.cpu_percent.round() as u64);

        // per-core history
        let cores = &self.cpu.cores;
        self.hist_cores
            .retain(|id, _| cores.iter().any(|core| core.id == *id));
        for core in cores {
            self.hist_cores
                .entry(core.id)
                .or_insert_with(|| History::new(HISTORY_CAPACITY))
                .push(core.percent.round() as u64);
        }

        // GPU / MEM history per device. Leave sleeping-device histories
        // untouched so sleep is not misrepresented as measured zero activity.
        for gpu in &mut self.gpus {
            if gpu.is_sleeping() {
                continue;
            }
            if let Some(app) = gpu.app.as_ref() {
                if let Some(gfx) = app.stat.activity.gfx {
                    gpu.hist_gpu.push(u64::from(gfx));
                }
                let memory = GpuMemory::from_app(app).fullest();
                gpu.hist_mem.push(memory.percent.round() as u64);
            }
        }

        // NPU aggregate: per-context fdinfo busy time when the driver reports
        // it, otherwise the firmware's own activity counters.
        let engine_counter =
            self.npu_info.as_ref().is_some_and(|n| n.engine_counter) && self.npu_sampled();
        let fdinfo = engine_counter
            .then(|| self.npu_clients().map(|client| client.busy_percent).sum())
            .flatten();
        let firmware = self
            .active_apps()
            .find_map(|app| app.stat.metrics.as_ref()?.get_npu_metrics());
        let (busy, telemetry) = npu_busy(fdinfo, firmware.as_ref().map(|m| m.npu_busy.as_slice()));
        self.npu_telemetry = telemetry;
        self.npu_firmware = firmware.map(|m| NpuFirmware::new(m.npuclk_freq, m.npu_power));
        if let Some(busy) = busy {
            self.hist_npu.push(busy);
        }
    }

    fn sample_processes(&mut self) {
        let clients = self.gpus.iter().enumerate().filter_map(|(index, gpu)| {
            let usage = &gpu.app.as_ref()?.stat.fdinfo.proc_usage;
            let pci = gpu.device_path.pci.to_string();
            Some(usage.iter().map(move |process| {
                let readable = process.ids_count > 0;
                let measured = readable && gpu.measured_pids.contains(&process.pid);
                Client {
                    pid: process.pid,
                    name: process.name.clone(),
                    usage: GpuClient {
                        gpu: index,
                        pci: pci.clone(),
                        vram_kib: readable.then_some(process.usage.vram_usage),
                        gtt_kib: readable.then_some(process.usage.gtt_usage),
                        gtt_change_kib: None,
                        engines: measured.then_some(Engines {
                            gfx: process.usage.gfx,
                            compute: process.usage.compute,
                            dma: process.usage.dma,
                        }),
                    },
                }
            }))
        });
        self.processes = self.process_sampler.sample(
            Path::new("/proc"),
            Instant::now(),
            rustix::param::clock_ticks_per_second(),
            self.collapse.all_processes,
            clients.flatten().collect(),
        );
    }

    /// Apply a change here and to the saved settings, leaving other saved
    /// settings as another instance may have set them.
    fn change_state(&mut self, change: impl Fn(&mut CollapseState)) {
        change(&mut self.collapse);
        self.notice = self
            .state_path
            .as_deref()
            .and_then(|path| {
                let mut saved =
                    CollapseState::load_from(path).unwrap_or_else(|_| self.collapse.clone());
                change(&mut saved);
                saved.save_to(path).err()
            })
            .map(|error| format!("settings not saved: {error}"));
    }

    pub fn next_section(&mut self) {
        self.move_section(1);
    }

    pub fn prev_section(&mut self) {
        self.move_section(Section::ALL.len() - 1);
    }

    fn move_section(&mut self, step: usize) {
        let len = Section::ALL.len();
        let current = self.section as usize;
        if let Some(next) = (1..len)
            .map(|n| (current + n * step) % len)
            .find(|&index| self.visible[index])
        {
            self.section = Section::ALL[next];
        }
    }

    pub fn toggle_collapse(&mut self) {
        let section = self.section;
        if !self.visible[section as usize] {
            return;
        }
        let collapsed = !self.is_collapsed(section);
        self.change_state(|state| match section {
            Section::Cpu => state.cpu = collapsed,
            Section::Gpu => state.gpu = collapsed,
            Section::Npu => state.npu = collapsed,
            Section::Processes => state.processes = collapsed,
        });
    }

    pub fn is_collapsed(&self, s: Section) -> bool {
        match s {
            Section::Cpu => self.collapse.cpu,
            Section::Gpu => self.collapse.gpu,
            Section::Npu => self.collapse.npu,
            Section::Processes => self.collapse.processes,
        }
    }
}

fn refresh_clients(app: &AppAmdgpuTop) {
    let proc = Path::new("/proc");
    if let Ok(mut index) = app.stat.arc_proc_index.lock() {
        let device = &app.device_path;
        clients::refresh(proc, &mut index, &[&device.render, &device.card]);
    }
    if let Some(device) = &app.xdna_device_path
        && let Ok(mut index) = app.stat.arc_xdna_proc_index.lock()
    {
        clients::refresh(proc, &mut index, &[&device.accel]);
    }
}

fn discover_devices() -> DiscoveredDevices {
    let mut device_paths = list_devices(
        Path::new(AMDGPU_DRIVER_PATH),
        DevicePath::get_device_path_list,
    );
    // libamdgpu_top discovers devices through read_dir(), whose order is
    // unspecified. PCI order is deterministic and matches the physical
    // ordering used by ROCm's system-management tools.
    device_paths.sort_by_key(|device| {
        let pci = device.pci;
        (pci.domain, pci.bus, pci.dev, pci.func)
    });
    for device_path in &mut device_paths {
        device_path.fill_amdgpu_device_name();
    }

    // Initialize only devices that are already awake. The backend's
    // suspended-list helper wakes one device when every GPU is asleep,
    // which is undesirable for a system monitor.
    let active_apps: Vec<AppAmdgpuTop> = device_paths
        .iter()
        .filter(|device_path| device_path.check_if_device_is_active())
        .filter_map(init_gpu)
        .collect();
    let npu_info = detect_npu(&active_apps);
    let gpus = pair_by_key(
        device_paths,
        active_apps,
        |device_path| device_path.pci,
        |app| app.device_path.pci,
    )
    .into_iter()
    .map(|(device_path, app)| GpuDevice::new(device_path, app))
    .collect::<Vec<_>>();

    let process_device_paths = process_device_paths(&gpus);

    DiscoveredDevices {
        gpus,
        process_device_paths,
        npu_info,
    }
}

/// The backend panics when it cannot list the driver directory. `catch_unwind`
/// covers a driver unloaded after the check.
fn list_devices<T>(driver: &Path, enumerate: fn() -> Vec<T>) -> Vec<T> {
    if fs::read_dir(driver).is_err() {
        return Vec::new();
    }
    catch_unwind(enumerate).unwrap_or_default()
}

/// The backend panics without libdrm or an accessible render node, so check
/// both first. `catch_unwind` covers a device that disappears after the check.
fn init_gpu(device_path: &DevicePath) -> Option<AppAmdgpuTop> {
    if device_path.libdrm_amdgpu.is_none() || !can_open(&device_path.render) {
        return None;
    }
    catch_unwind(AssertUnwindSafe(|| {
        let device = device_path.init().ok()?;
        AppAmdgpuTop::new(device, device_path.clone(), &AppOption::default())
    }))
    .ok()
    .flatten()
}

fn can_open(path: &Path) -> bool {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .is_ok()
}

fn process_device_paths(gpus: &[GpuDevice]) -> Vec<DevicePath> {
    let mut device_paths = Vec::with_capacity(gpus.len() * 2);
    device_paths.extend(gpus.iter().map(|gpu| gpu.device_path.clone()));
    device_paths.extend(
        gpus.iter()
            .filter_map(|gpu| gpu.app.as_ref()?.xdna_device_path.clone()),
    );
    device_paths
}

fn send_process_targets_after_activation<T>(
    sender: &Sender<T>,
    device_activated: bool,
    targets: impl FnOnce() -> T,
) {
    if device_activated {
        let _ = sender.send(targets());
    }
}

// Keep one process-index worker for the application's lifetime, but let device
// activation or manual refresh replace its targets. This avoids leaking a
// permanent backend worker whenever the target set changes.
fn spawn_process_index_thread(initial_device_paths: Vec<DevicePath>) -> Sender<Vec<DevicePath>> {
    let (sender, receiver) = mpsc::channel();

    std::thread::spawn(move || {
        let mut device_paths = initial_device_paths;
        let mut index = Vec::new();
        let interval = Duration::from_secs(PROCESS_INDEX_REFRESH_SECS);

        loop {
            if !device_paths.is_empty() {
                let all_processes = stat::get_process_list();

                for device_path in &device_paths {
                    let paths: &[&PathBuf] = if device_path.is_amdgpu() {
                        &[&device_path.render, &device_path.card]
                    } else {
                        &[&device_path.accel]
                    };
                    stat::update_index_by_all_proc(&mut index, paths, &all_processes);

                    if let Ok(mut current_index) = device_path.arc_proc_index.lock() {
                        current_index.clone_from(&index);
                    }
                }
            }

            match receiver.recv_timeout(interval) {
                Ok(refreshed_device_paths) => {
                    device_paths = refreshed_device_paths;
                    while let Ok(newer_device_paths) = receiver.try_recv() {
                        device_paths = newer_device_paths;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });

    sender
}

fn pair_by_key<L, R, K: PartialEq>(
    left: Vec<L>,
    mut right: Vec<R>,
    left_key: impl Fn(&L) -> K,
    right_key: impl Fn(&R) -> K,
) -> Vec<(L, Option<R>)> {
    left.into_iter()
        .map(|left_item| {
            let key = left_key(&left_item);
            let right_item = right
                .iter()
                .position(|right_item| right_key(right_item) == key)
                .map(|position| right.remove(position));
            (left_item, right_item)
        })
        .collect()
}

fn same_npu_device(previous: Option<&NpuInfo>, refreshed: Option<&NpuInfo>) -> bool {
    match (previous, refreshed) {
        (Some(previous), Some(refreshed)) => {
            previous.bdf == refreshed.bdf && previous.name == refreshed.name
        }
        (None, None) => true,
        _ => false,
    }
}

fn activate_if_awake<T>(
    app: &mut Option<T>,
    is_awake: bool,
    initialize: impl FnOnce() -> Option<T>,
) -> bool {
    if app.is_some() || !is_awake {
        return false;
    }

    *app = initialize();
    app.is_some()
}

fn detect_npu(apps: &[AppAmdgpuTop]) -> Option<NpuInfo> {
    if let Some(info) = apps.iter().find_map(|app| {
        app.xdna_device_path.as_ref().map(|device_path| {
            let probe = probe_fdinfo(&device_path.accel);
            NpuInfo::from_device_path(device_path, app.xdna_fw_version.clone(), probe)
        })
    }) {
        return Some(info);
    }

    detect_npu_from_sysfs()
}

impl NpuInfo {
    fn from_device_path(
        device_path: &DevicePath,
        fw_version: Option<String>,
        probe: FdinfoProbe,
    ) -> Self {
        let name = if device_path.device_name.trim().is_empty() {
            read_trim(device_path.sysfs_path.join("vbnv")).unwrap_or_else(|| "XDNA NPU".to_string())
        } else {
            device_path.device_name.clone()
        };
        let fw_version = fw_version.or_else(|| device_path.get_xdna_fw_version().ok());

        Self {
            name,
            bdf: device_path.pci.to_string(),
            fw_version,
            fdinfo_supported: probe.driver,
            engine_counter: probe.engine_counter,
        }
    }
}

fn detect_npu_from_sysfs() -> Option<NpuInfo> {
    let entries = fs::read_dir("/sys/class/accel").ok()?;

    for entry in entries.flatten() {
        let accel_name = entry.file_name();
        let accel_path = PathBuf::from("/dev/accel").join(&accel_name);
        let Ok(sysfs_path) = fs::canonicalize(entry.path().join("device")) else {
            continue;
        };

        // AMD XDNA accel devices expose these attributes via amdxdna. This is a
        // presence check only; fdinfo telemetry is optional and may be missing on
        // newer kernels even when the NPU itself is usable.
        if !(sysfs_path.join("device_type").exists() && sysfs_path.join("vbnv").exists()) {
            continue;
        }

        let name = read_trim(sysfs_path.join("vbnv")).unwrap_or_else(|| "XDNA NPU".to_string());
        let bdf = sysfs_path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("unknown")
            .to_string();
        let fw_version = read_trim(sysfs_path.join("fw_version"));
        let probe = probe_fdinfo(&accel_path);

        return Some(NpuInfo {
            name,
            bdf,
            fw_version,
            fdinfo_supported: probe.driver,
            engine_counter: probe.engine_counter,
        });
    }

    None
}

fn read_trim(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The XDNA fdinfo engine key that libamdgpu_top 0.11.5 parses.
const XDNA_PARSED_ENGINE_KEY: &str = "drm-engine-npu-amdxdna:";

/// What the accel driver's DRM fdinfo exposes for a client.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct FdinfoProbe {
    driver: bool,
    engine_counter: bool,
}

fn probe_fdinfo(accel_path: &Path) -> FdinfoProbe {
    let Ok(file) = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(accel_path)
    else {
        return FdinfoProbe::default();
    };
    let fd = file.as_raw_fd();

    fs::read_to_string(format!("/proc/self/fdinfo/{fd}"))
        .map(|s| parse_fdinfo_probe(&s))
        .unwrap_or_default()
}

fn parse_fdinfo_probe(fdinfo: &str) -> FdinfoProbe {
    FdinfoProbe {
        driver: fdinfo.lines().any(|line| line.starts_with("drm-driver")),
        // Driver trees disagree on the engine name. libamdgpu_top 0.11.5 parses
        // only the legacy `npu-amdxdna` key and reports 0 for the staging
        // `amdxdna_accel_driver` one, so only the legacy key is usable.
        engine_counter: fdinfo
            .lines()
            .any(|line| line.starts_with(XDNA_PARSED_ENGINE_KEY)),
    }
}

/// Device-level NPU busy percent and its source.
///
/// One process's use of the NPU. `None` when its fdinfo cannot be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NpuClient {
    pub pid: i32,
    pub name: String,
    pub contexts: Option<usize>,
    pub memory_kib: Option<u64>,
    /// Also `None` without an engine counter or a second reading.
    pub busy_percent: Option<i64>,
}

impl NpuClient {
    fn new(usage: &XdnaProcUsage, measured: bool, engine_counter: bool) -> Self {
        let readable = usage.ids_count > 0;
        Self {
            pid: usage.pid,
            name: usage.name.clone(),
            contexts: readable.then_some(usage.ids_count),
            memory_kib: readable.then_some(usage.usage.total_memory),
            busy_percent: (readable && measured && engine_counter)
                .then_some(usage.usage.npu.max(0)),
        }
    }
}

/// fdinfo engine time wins when it is known for every client. Otherwise the busiest
/// valid `gpu_metrics` IPU column is used (`u16::MAX` marks an unsupported
/// column). With neither, utilization is unknown rather than 0%.
fn npu_busy(fdinfo: Option<i64>, firmware_columns: Option<&[u16]>) -> (Option<u64>, NpuTelemetry) {
    if let Some(fdinfo_sum) = fdinfo {
        return (Some(fdinfo_sum.clamp(0, 100) as u64), NpuTelemetry::Fdinfo);
    }
    match firmware_columns.and_then(|columns| columns.iter().copied().filter(|&b| b <= 100).max()) {
        Some(busy) => (Some(u64::from(busy)), NpuTelemetry::Firmware),
        None => (None, NpuTelemetry::Unavailable),
    }
}

pub fn effective_power_cap(current_watts: u32, default_watts: u32) -> Option<u32> {
    [current_watts, default_watts]
        .into_iter()
        .find(|watts| *watts > 0)
}

pub fn supported_metric(value: Option<u16>) -> Option<u16> {
    value.filter(|value| *value != u16::MAX)
}

/// DRAM reads and writes in MB/s, on APUs whose firmware reports them.
pub fn dram_bandwidth(app: &AppAmdgpuTop) -> (Option<u16>, Option<u16>) {
    app.stat.metrics.as_ref().map_or((None, None), |metrics| {
        (
            supported_metric(metrics.get_average_dram_reads()),
            supported_metric(metrics.get_average_dram_writes()),
        )
    })
}

/// APUs with more dedicated VRAM than this show VRAM and GTT separately.
const SEPARATE_POOLS_MIN_VRAM: u64 = 1 << 30;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MemPool {
    pub label: &'static str,
    pub percent: f64,
    pub used_bytes: u64,
    pub total_bytes: u64,
}

impl MemPool {
    fn new(label: &'static str, (used_bytes, total_bytes): (u64, u64)) -> Self {
        let percent = if total_bytes == 0 {
            0.0
        } else {
            (used_bytes as f64 / total_bytes as f64 * 100.0).clamp(0.0, 100.0)
        };
        Self {
            label,
            percent,
            used_bytes,
            total_bytes,
        }
    }
}

/// A combined total would hide a full VRAM pool, so large APU carve-outs are
/// kept separate from GTT.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GpuMemory {
    pub primary: MemPool,
    pub gtt: Option<MemPool>,
}

impl GpuMemory {
    pub(crate) fn new(is_apu: bool, vram: (u64, u64), gtt: (u64, u64)) -> Self {
        if !is_apu {
            return Self {
                primary: MemPool::new("MEM", vram),
                gtt: None,
            };
        }
        if vram.1 > SEPARATE_POOLS_MIN_VRAM {
            return Self {
                primary: MemPool::new("VRAM", vram),
                gtt: Some(MemPool::new("GTT", gtt)),
            };
        }
        Self {
            primary: MemPool::new(
                "MEM",
                (vram.0.saturating_add(gtt.0), vram.1.saturating_add(gtt.1)),
            ),
            gtt: None,
        }
    }

    /// Uses total rather than usable sizes: usable excludes pinned memory, which
    /// usage includes.
    pub fn from_app(app: &AppAmdgpuTop) -> Self {
        let usage = &app.stat.vram_usage.0;
        Self::new(
            app.device_info.is_apu,
            (usage.vram.heap_usage, usage.vram.total_heap_size),
            (usage.gtt.heap_usage, usage.gtt.total_heap_size),
        )
    }

    pub fn fullest(&self) -> MemPool {
        match self.gtt {
            Some(gtt) if gtt.percent > self.primary.percent => gtt,
            _ => self.primary,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::mpsc::{self, TryRecvError};

    use libamdgpu_top::AMDGPU::ASIC_NAME;
    use libamdgpu_top::stat::GpuActivity;

    use super::{
        App, CollapseState, Column, FdinfoProbe, GpuMemory, NpuClient, NpuFirmware, NpuInfo,
        NpuTelemetry, XdnaProcUsage, activate_if_awake, can_open, corrected_activity, list_devices,
        npu_busy, pair_by_key, parse_fdinfo_probe, same_npu_device,
        send_process_targets_after_activation,
    };

    #[test]
    fn unreadable_driver_directory_lists_no_devices() {
        use std::fs::{Permissions, create_dir, read_dir, remove_dir, set_permissions};
        use std::os::unix::fs::PermissionsExt;

        let directory =
            std::env::temp_dir().join(format!("amdtop-driver-test-{}", std::process::id()));
        create_dir(&directory).expect("create test directory");
        assert_eq!(list_devices(&directory, || vec![1]), [1]);
        assert!(list_devices::<u8>(&directory, || panic!("driver unloaded")).is_empty());

        set_permissions(&directory, Permissions::from_mode(0o000)).expect("chmod");
        // Root can read it anyway.
        if read_dir(&directory).is_err() {
            assert!(list_devices(&directory, || vec![1]).is_empty());
        }
        remove_dir(&directory).expect("remove test directory");
        assert!(list_devices(&directory, || vec![1]).is_empty());
    }

    #[test]
    fn instances_keep_each_others_settings() {
        let directory =
            std::env::temp_dir().join(format!("amdtop-instances-test-{}", std::process::id()));
        let path = directory.join("state.json");
        let mut a = App::without_devices(Some(path.clone()));
        let mut b = App::without_devices(Some(path.clone()));

        a.toggle_background();
        a.cycle_sort_key(true);
        b.cycle_block(true);
        b.toggle_collapse();

        let saved = CollapseState::load_from(&path).expect("load saved settings");
        assert!(saved.transparent);
        assert_eq!(saved.process_sort_key, 1);
        assert_eq!(saved.block_style, 1);
        assert!(saved.gpu);
        // B keeps its own view of what A changed.
        assert!(!b.collapse.transparent);
        std::fs::remove_dir_all(directory).expect("remove test directory");
    }

    #[test]
    fn unsupported_npu_firmware_fields_are_dropped() {
        let firmware = NpuFirmware::new(1800, u16::MAX);
        assert_eq!((firmware.clock_mhz, firmware.power_w), (Some(1800), None));
        let firmware = NpuFirmware::new(u16::MAX, 1600);
        assert_eq!((firmware.clock_mhz, firmware.power_w), (None, Some(1.6)));
    }

    #[test]
    fn missing_render_nodes_are_not_openable() {
        assert!(can_open(Path::new("/dev/null")));
        assert!(!can_open(Path::new("/nonexistent/renderD128")));
    }

    #[test]
    fn each_view_keeps_its_own_sort() {
        let mut app = App::without_devices(None);
        assert!(app.process_sort() == (Column::Gpu, false));
        app.cycle_sort_key(false);
        assert!(app.process_sort() == (Column::Cpu, true));

        app.toggle_memory_columns();
        assert!(app.process_sort() == (Column::Gpu, false));
        app.cycle_sort_key(false);
        app.toggle_sort_dir();
        assert!(app.process_sort() == (Column::GttChange, false));
        app.cycle_sort_key(true);
        assert!(app.process_sort() == (Column::Gpu, false));

        app.toggle_memory_columns();
        assert!(app.process_sort() == (Column::Cpu, true));
        // A column the view does not have falls back to native order.
        app.collapse.process_sort_key = Column::Swap as usize;
        assert!(app.process_sort() == (Column::Gpu, false));
    }

    #[test]
    fn all_processes_are_listed_on_request() {
        let mut app = App::without_devices(None);
        app.sample(std::time::Duration::from_secs(1));
        assert!(app.processes.is_empty());
        app.toggle_all_processes();
        let own_pid = std::process::id() as i32;
        assert!(app.processes.iter().any(|process| process.pid == own_pid));
        app.toggle_all_processes();
        assert!(app.processes.is_empty());
    }

    #[test]
    fn fdinfo_probe_detects_driver_and_engine_counter_separately() {
        // In-tree amdxdna (Linux 7.x): memory keys only, no busy-time counter.
        let in_tree = "pos:\t0\ndrm-driver:\tamdxdna_accel_driver\ndrm-client-id:\t31\n\
                       drm-total-memory:\t6153652 KiB\n";
        // Legacy and staging drivers use different engine key names.
        let legacy = "drm-driver:\tamdxdna_accel_driver\ndrm-engine-npu-amdxdna:\t76360 ns\n";
        let staging = "drm-driver:\tamdxdna_accel_driver\ndrm-engine-amdxdna_accel_driver:\t0 ns\n";

        assert_eq!(
            parse_fdinfo_probe(in_tree),
            FdinfoProbe {
                driver: true,
                engine_counter: false
            }
        );
        assert!(parse_fdinfo_probe(legacy).engine_counter);
        // libamdgpu_top 0.11.5 parses only the legacy key and reports 0 for
        // the staging one, so that counter is not usable; the firmware
        // fallback must stay in charge.
        assert!(!parse_fdinfo_probe(staging).engine_counter);
        assert_eq!(parse_fdinfo_probe("pos:\t0\n"), FdinfoProbe::default());
    }

    #[test]
    fn npu_busy_prefers_fdinfo_engine_time_when_the_driver_reports_it() {
        assert_eq!(
            npu_busy(Some(42), Some(&[90, 90])),
            (Some(42), NpuTelemetry::Fdinfo)
        );
        assert_eq!(npu_busy(Some(250), None), (Some(100), NpuTelemetry::Fdinfo));
    }

    #[test]
    fn npu_busy_falls_back_to_firmware_metrics_without_an_engine_counter() {
        // The busiest column is the device-level utilization.
        assert_eq!(
            npu_busy(None, Some(&[80, 99, 75, 0])),
            (Some(99), NpuTelemetry::Firmware)
        );
        // 0xFFFF marks an unsupported column in gpu_metrics.
        assert_eq!(
            npu_busy(None, Some(&[u16::MAX, 12])),
            (Some(12), NpuTelemetry::Firmware)
        );
    }

    #[test]
    fn unreadable_npu_clients_are_unknown() {
        let mut usage = XdnaProcUsage {
            pid: 10,
            ids_count: 2,
            ..XdnaProcUsage::default()
        };
        usage.usage.total_memory = 64;
        usage.usage.npu = 40;
        let read = |usage: &XdnaProcUsage, measured, engine_counter| {
            let client = NpuClient::new(usage, measured, engine_counter);
            (client.contexts, client.memory_kib, client.busy_percent)
        };
        assert_eq!(read(&usage, true, true), (Some(2), Some(64), Some(40)));
        assert_eq!(read(&usage, false, true), (Some(2), Some(64), None));
        assert_eq!(read(&usage, true, false), (Some(2), Some(64), None));
        // Nothing was read, so the backend's zeros mean nothing.
        let unreadable = XdnaProcUsage {
            pid: 10,
            ..XdnaProcUsage::default()
        };
        assert_eq!(read(&unreadable, true, true), (None, None, None));
    }

    #[test]
    fn npu_busy_is_unavailable_without_any_telemetry() {
        assert_eq!(npu_busy(None, None), (None, NpuTelemetry::Unavailable));
        assert_eq!(
            npu_busy(None, Some(&[u16::MAX; 8])),
            (None, NpuTelemetry::Unavailable)
        );
        assert_eq!(npu_busy(None, Some(&[])), (None, NpuTelemetry::Unavailable));
    }

    #[test]
    fn device_merge_retains_sleeping_gpus_in_discovery_order() {
        let devices = vec![1, 2, 3];
        let active = vec![(3, "gpu3"), (1, "gpu1")];

        let merged = pair_by_key(devices, active, |device| *device, |app| app.0);

        assert_eq!(
            merged,
            vec![(1, Some((1, "gpu1"))), (2, None), (3, Some((3, "gpu3"))),]
        );
    }

    #[test]
    fn device_refresh_preserves_state_only_for_the_same_hardware() {
        let discovered = vec![(1, 10, 1), (2, 20, 1), (3, 30, 1), (4, 40, 1)];
        let previous = vec![
            (1, 10, 1, "gpu1-history"),
            (2, 99, 1, "different-device"),
            (3, 30, 2, "different-revision"),
            (5, 50, 1, "removed"),
        ];

        let paired = pair_by_key(
            discovered,
            previous,
            |device| (device.0, device.1, device.2),
            |device| (device.0, device.1, device.2),
        );

        assert_eq!(
            paired,
            vec![
                ((1, 10, 1), Some((1, 10, 1, "gpu1-history"))),
                ((2, 20, 1), None),
                ((3, 30, 1), None),
                ((4, 40, 1), None),
            ]
        );
    }

    #[test]
    fn npu_refresh_preserves_state_only_for_the_same_hardware() {
        let previous = NpuInfo {
            name: "Ryzen AI".into(),
            bdf: "0000:c4:00.1".into(),
            fw_version: Some("1".into()),
            fdinfo_supported: false,
            engine_counter: false,
        };
        let same_npu_new_firmware = NpuInfo {
            fw_version: Some("2".into()),
            fdinfo_supported: true,
            ..previous.clone()
        };
        let replacement = NpuInfo {
            name: "Different NPU".into(),
            ..previous.clone()
        };

        assert!(same_npu_device(
            Some(&previous),
            Some(&same_npu_new_firmware)
        ));
        assert!(!same_npu_device(Some(&previous), Some(&replacement)));
        assert!(!same_npu_device(Some(&previous), None));
        assert!(same_npu_device(None, None));
    }

    #[test]
    fn sleeping_gpu_is_initialized_only_after_it_wakes() {
        let mut app = None;
        let mut initialization_count = 0;

        assert!(!activate_if_awake(&mut app, false, || {
            initialization_count += 1;
            Some("active")
        }));
        assert_eq!(app, None);
        assert_eq!(initialization_count, 0);

        assert!(activate_if_awake(&mut app, true, || {
            initialization_count += 1;
            Some("active")
        }));
        assert_eq!(app, Some("active"));
        assert_eq!(initialization_count, 1);

        assert!(!activate_if_awake(&mut app, true, || {
            initialization_count += 1;
            Some("replacement")
        }));
        assert_eq!(app, Some("active"));
        assert_eq!(initialization_count, 1);
    }

    #[test]
    fn awake_gpu_initialization_can_be_retried_after_a_failure() {
        let mut app = None;

        assert!(!activate_if_awake(&mut app, true, || None::<&str>));
        assert_eq!(app, None);
        assert!(activate_if_awake(&mut app, true, || Some("active")));
        assert_eq!(app, Some("active"));
    }

    #[test]
    fn device_activation_replaces_process_index_targets() {
        let (sender, receiver) = mpsc::channel();
        let mut collected_targets = false;

        send_process_targets_after_activation(&sender, false, || {
            collected_targets = true;
            vec![1, 2]
        });
        assert!(!collected_targets);
        assert_eq!(receiver.try_recv(), Err(TryRecvError::Empty));

        send_process_targets_after_activation(&sender, true, || {
            collected_targets = true;
            vec![1, 2]
        });
        assert!(collected_targets);
        assert_eq!(receiver.recv().unwrap(), vec![1, 2]);
    }

    const GIB: u64 = 1 << 30;

    #[test]
    fn small_apu_carve_outs_are_combined_with_gtt() {
        let half_gib = GIB / 2;
        let memory = GpuMemory::new(true, (half_gib, half_gib), (31 * GIB + half_gib, 117 * GIB));

        assert_eq!(memory.gtt, None);
        assert_eq!(memory.primary.label, "MEM");
        assert_eq!(memory.primary.used_bytes, 32 * GIB);
        assert_eq!(memory.primary.total_bytes, 117 * GIB + half_gib);
        assert_eq!(GpuMemory::new(true, (0, GIB), (0, GIB)).gtt, None);
    }

    #[test]
    fn large_apu_carve_outs_are_reported_beside_gtt() {
        // Issue #6
        let memory = GpuMemory::new(true, (58 * GIB, 64 * GIB), (109 << 20, 32 * GIB));
        let gtt = memory.gtt.expect("separate GTT pool");

        assert_eq!(
            (
                memory.primary.label,
                memory.primary.used_bytes,
                memory.primary.total_bytes
            ),
            ("VRAM", 58 * GIB, 64 * GIB)
        );
        assert_eq!(
            (gtt.label, gtt.used_bytes, gtt.total_bytes),
            ("GTT", 109 << 20, 32 * GIB)
        );
    }

    #[test]
    fn discrete_gpus_report_only_vram() {
        let memory = GpuMemory::new(false, (8 * GIB, 16 * GIB), (GIB, 64 * GIB));

        assert_eq!(memory.gtt, None);
        assert_eq!(memory.primary.label, "MEM");
        assert_eq!(memory.primary.percent, 50.0);
    }

    #[test]
    fn single_value_views_follow_the_fullest_pool() {
        let vram_full = GpuMemory::new(true, (58 * GIB, 64 * GIB), (GIB, 32 * GIB));
        let gtt_full = GpuMemory::new(true, (GIB, 64 * GIB), (30 * GIB, 32 * GIB));

        assert_eq!(vram_full.fullest().label, "VRAM");
        assert_eq!(gtt_full.fullest().label, "GTT");
    }

    #[test]
    fn activity_override_applies_only_to_van_gogh() {
        let backend = activity(Some(0), None, Some(3));
        let sysfs = activity(Some(100), None, Some(0));

        let deck = corrected_activity(ASIC_NAME::CHIP_VANGOGH, backend.clone(), || sysfs.clone());
        assert_eq!((deck.gfx, deck.umc, deck.media), (Some(100), None, Some(0)));

        for asic in [ASIC_NAME::CHIP_RAVEN, ASIC_NAME::CHIP_NAVI21] {
            let other = corrected_activity(asic, backend.clone(), || unreachable!());
            assert_eq!(
                (other.gfx, other.umc, other.media),
                (Some(0), None, Some(3))
            );
        }
    }

    #[test]
    fn activity_override_keeps_backend_values_without_sysfs_attributes() {
        let backend = activity(Some(1), Some(2), Some(3));
        let kept = corrected_activity(ASIC_NAME::CHIP_VANGOGH, backend, || {
            activity(None, None, None)
        });
        assert_eq!(
            (kept.gfx, kept.umc, kept.media),
            (Some(1), Some(2), Some(3))
        );
    }

    fn activity(gfx: Option<u16>, umc: Option<u16>, media: Option<u16>) -> GpuActivity {
        GpuActivity { gfx, umc, media }
    }

    #[test]
    fn memory_percentages_handle_zero_and_overcommitted_pools() {
        let percent = |vram| GpuMemory::new(false, vram, (0, 0)).primary.percent;
        assert_eq!(percent((10, 0)), 0.0);
        assert_eq!(percent((200, 100)), 100.0);
    }
}
