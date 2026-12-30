//! Per-process CPU, memory, and GPU usage, tracked by process lifetime.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

/// Memory changes compare against a sample about this old.
const CHANGE_WINDOW: Duration = Duration::from_secs(60);
/// Older samples (after a pause or a long interval) are not a 60-second
/// baseline.
const MAX_BASELINE_AGE: Duration = Duration::from_secs(75);
/// Switching views resamples at once. CPU% over so short a time is noise, so the
/// last value is kept. Well below the shortest sampling interval (0.5 s), which
/// varies with the time spent reading GPUs.
const MIN_CPU_INTERVAL: Duration = Duration::from_millis(200);
/// Limits history to 150 samples per value.
const MIN_HISTORY_INTERVAL: Duration = Duration::from_millis(500);

/// Percent of the sampling interval.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Engines {
    pub gfx: i64,
    pub compute: i64,
    pub dma: i64,
}

/// One process's use of one GPU.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuClient {
    pub gpu: usize,
    pub pci: String,
    /// `None` when the client cannot be read.
    pub vram_kib: Option<u64>,
    pub gtt_kib: Option<u64>,
    pub gtt_change_kib: Option<i64>,
    /// `None` until two readings are available.
    pub engines: Option<Engines>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Process {
    pub pid: i32,
    pub name: String,
    pub uid: Option<u32>,
    pub threads: Option<u32>,
    pub rss_kib: Option<u64>,
    pub swap_kib: Option<u64>,
    pub rss_change_kib: Option<i64>,
    /// 100% is one logical CPU.
    pub cpu_percent: Option<f64>,
    pub gpus: Vec<GpuClient>,
}

/// Process-table columns. Sort settings store these numbers, so keep them
/// stable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Column {
    /// Also the native order.
    Gpu = 0,
    Pid = 1,
    Name = 2,
    Rss = 3,
    Vram = 4,
    Gtt = 5,
    Gfx = 6,
    Compute = 7,
    Dma = 8,
    Cpu = 9,
    Swap = 10,
    RssChange = 11,
    GttChange = 12,
}

impl Column {
    const ENGINE_VIEW: [Self; 10] = [
        Self::Gpu,
        Self::Pid,
        Self::Name,
        Self::Rss,
        Self::Vram,
        Self::Gtt,
        Self::Gfx,
        Self::Compute,
        Self::Dma,
        Self::Cpu,
    ];
    const MEMORY_VIEW: [Self; 9] = [
        Self::Gpu,
        Self::Pid,
        Self::Name,
        Self::Rss,
        Self::Swap,
        Self::Vram,
        Self::Gtt,
        Self::RssChange,
        Self::GttChange,
    ];

    pub fn view(memory: bool) -> &'static [Self] {
        if memory {
            &Self::MEMORY_VIEW
        } else {
            &Self::ENGINE_VIEW
        }
    }

    /// Usage columns start with the highest value first.
    pub fn sorts_descending(self) -> bool {
        !matches!(self, Self::Gpu | Self::Pid | Self::Name)
    }
}

#[derive(Default)]
struct Trend(VecDeque<(Instant, u64)>);

#[derive(Default)]
struct Tracked {
    cpu: Option<(Instant, u64)>,
    cpu_percent: Option<f64>,
    rss: Trend,
    gtt: HashMap<String, Trend>,
}

#[derive(Default)]
pub struct ProcessSampler {
    /// By PID and start time, so a reused PID starts over.
    tracked: HashMap<(i32, u64), Tracked>,
}

pub struct Client {
    pub pid: i32,
    pub name: String,
    pub usage: GpuClient,
}

impl Trend {
    fn push(&mut self, now: Instant, value: u64) -> Option<i64> {
        let age = |then: Instant| now.saturating_duration_since(then);
        while self
            .0
            .get(1)
            .is_some_and(|&(then, _)| age(then) >= CHANGE_WINDOW)
        {
            self.0.pop_front();
        }
        let change = self
            .0
            .front()
            .filter(|&&(then, _)| (CHANGE_WINDOW..=MAX_BASELINE_AGE).contains(&age(then)))
            .map(|&(_, old)| value.cast_signed().saturating_sub(old.cast_signed()));
        if self
            .0
            .back()
            .is_none_or(|&(then, _)| age(then) >= MIN_HISTORY_INTERVAL)
        {
            self.0.push_back((now, value));
        }
        change
    }
}

impl Tracked {
    fn update_cpu(&mut self, now: Instant, ticks: u64, ticks_per_second: u64) {
        if let Some((then, old)) = self.cpu {
            let elapsed = now.saturating_duration_since(then);
            if elapsed < MIN_CPU_INTERVAL {
                return;
            }
            self.cpu_percent = ticks.checked_sub(old).map(|delta| {
                delta as f64 / ticks_per_second.max(1) as f64 / elapsed.as_secs_f64() * 100.0
            });
        }
        self.cpu = Some((now, ticks));
    }
}

impl ProcessSampler {
    /// GPU clients, plus every other user-space process when `all` is set.
    /// Returned in PID order.
    pub fn sample(
        &mut self,
        proc: &Path,
        now: Instant,
        ticks_per_second: u64,
        all: bool,
        clients: Vec<Client>,
    ) -> Vec<Process> {
        let mut found: BTreeMap<i32, Process> = BTreeMap::new();
        for client in clients {
            let process = found.entry(client.pid).or_default();
            process.name = client.name;
            process.gpus.push(client.usage);
        }
        if all {
            for pid in list_pids(proc) {
                found.entry(pid).or_default();
            }
        }

        let mut previous = std::mem::take(&mut self.tracked);
        found
            .into_iter()
            .filter_map(|(pid, mut process)| {
                process.pid = pid;
                let directory = proc.join(pid.to_string());
                let is_client = !process.gpus.is_empty();
                let stat = read(&directory, "stat").and_then(|text| parse_stat(&text));
                if !is_client && stat.as_ref().is_none_or(|stat| stat.kernel_thread) {
                    return None;
                }
                let status = read(&directory, "status")
                    .map(|text| parse_status(&text))
                    .unwrap_or_default();
                if !is_client && !status.has_memory {
                    return None; // Zombie.
                }
                process.uid = status.uid;
                process.threads = status.threads;
                process.rss_kib = status.rss_kib;
                process.swap_kib = status.swap_kib;

                if let Some(stat) = stat {
                    if !is_client {
                        process.name = stat.name;
                    }
                    let key = (pid, stat.start_ticks);
                    let mut tracked = previous.remove(&key).unwrap_or_default();
                    tracked.update_cpu(now, stat.cpu_ticks, ticks_per_second);
                    process.cpu_percent = tracked.cpu_percent;
                    process.rss_change_kib =
                        process.rss_kib.and_then(|rss| tracked.rss.push(now, rss));
                    let mut old_gtt = std::mem::take(&mut tracked.gtt);
                    for usage in &mut process.gpus {
                        let mut trend = old_gtt.remove(&usage.pci).unwrap_or_default();
                        usage.gtt_change_kib = usage.gtt_kib.and_then(|gtt| trend.push(now, gtt));
                        tracked.gtt.insert(usage.pci.clone(), trend);
                    }
                    self.tracked.insert(key, tracked);
                }
                Some(process)
            })
            .collect()
    }
}

fn read(directory: &Path, file: &str) -> Option<String> {
    let bytes = fs::read(directory.join(file)).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn list_pids(proc: &Path) -> Vec<i32> {
    fs::read_dir(proc).map_or_else(
        |_| Vec::new(),
        |entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
                .collect()
        },
    )
}

/// Arguments joined with spaces. `None` when unreadable or empty.
pub fn read_command(proc: &Path, pid: i32) -> Option<String> {
    let bytes = fs::read(proc.join(pid.to_string()).join("cmdline")).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let command = text.trim_end_matches('\0').replace('\0', " ");
    (!command.is_empty()).then_some(command)
}

struct Stat {
    name: String,
    kernel_thread: bool,
    cpu_ticks: u64,
    start_ticks: u64,
}

fn parse_stat(text: &str) -> Option<Stat> {
    const PF_KTHREAD: u64 = 0x0020_0000;
    // The name can contain spaces and parentheses.
    let (head, tail) = text.rsplit_once(')')?;
    let fields: Vec<&str> = tail.split_whitespace().collect();
    let number = |index: usize| fields.get(index)?.parse::<u64>().ok();
    Some(Stat {
        name: head.split_once('(')?.1.to_string(),
        kernel_thread: number(6)? & PF_KTHREAD != 0,
        cpu_ticks: number(11)?.saturating_add(number(12)?),
        start_ticks: number(19)?,
    })
}

#[derive(Default)]
struct Status {
    has_memory: bool,
    uid: Option<u32>,
    threads: Option<u32>,
    rss_kib: Option<u64>,
    swap_kib: Option<u64>,
}

fn parse_status(text: &str) -> Status {
    let mut status = Status::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let mut fields = value.split_whitespace();
        let first = fields.next();
        let kib = || first?.parse().ok().filter(|_| value.ends_with(" kB"));
        match key {
            "Uid" => status.uid = first.and_then(|uid| uid.parse().ok()),
            "Threads" => status.threads = first.and_then(|count| count.parse().ok()),
            "VmSize" => status.has_memory = true,
            "VmRSS" => status.rss_kib = kib(),
            "VmSwap" => status.swap_kib = kib(),
            _ => {}
        }
    }
    status
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use super::{Client, Engines, GpuClient, Process, ProcessSampler, read_command};

    const HZ: u64 = 100;
    const GPU_A: &str = "0000:03:00.0";
    const GPU_B: &str = "0000:83:00.0";

    struct FakeProc {
        root: PathBuf,
        sampler: ProcessSampler,
        start: Instant,
    }

    impl FakeProc {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("amdtop-proc-{name}-{}", std::process::id()));
            fs::create_dir_all(&root).expect("create fixture");
            Self {
                root,
                sampler: ProcessSampler::default(),
                start: Instant::now(),
            }
        }

        fn process(&self, pid: i32, name: &str, start_ticks: u64, cpu_ticks: u64, rss_kib: u64) {
            self.stat(pid, name, 'S', 0, start_ticks, cpu_ticks);
            self.write(
                pid,
                "status",
                &format!(
                    "Name:\t{name}\nUid:\t1000\t1000\t1000\t1000\nVmSize:\t9 kB\n\
                     VmRSS:\t{rss_kib} kB\nVmSwap:\t7 kB\nThreads:\t3\n"
                ),
            );
        }

        fn stat(&self, pid: i32, name: &str, state: char, flags: u64, start: u64, cpu: u64) {
            self.write(
                pid,
                "stat",
                &format!(
                    "{pid} ({name}) {state} 1 1 1 0 -1 {flags} 0 0 0 0 {cpu} 0 0 0 20 0 3 0 {start} 0"
                ),
            );
        }

        fn write(&self, pid: i32, file: &str, text: &str) {
            let directory = self.root.join(pid.to_string());
            fs::create_dir_all(&directory).expect("create process directory");
            fs::write(directory.join(file), text).expect("write process file");
        }

        fn sample(&mut self, seconds: u64, all: bool, clients: Vec<Client>) -> Vec<Process> {
            self.sample_at(Duration::from_secs(seconds), all, clients)
        }

        fn sample_at(&mut self, at: Duration, all: bool, clients: Vec<Client>) -> Vec<Process> {
            self.sampler
                .sample(&self.root, self.start + at, HZ, all, clients)
        }
    }

    impl Drop for FakeProc {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn client(pid: i32, pci: &str, gtt_kib: u64) -> Client {
        Client {
            pid,
            name: "gpu-app".into(),
            usage: GpuClient {
                gpu: usize::from(pci == GPU_B),
                pci: pci.into(),
                vram_kib: Some(5),
                gtt_kib: Some(gtt_kib),
                gtt_change_kib: None,
                engines: Some(Engines::default()),
            },
        }
    }

    #[test]
    fn default_view_reads_only_gpu_clients() {
        let mut proc = FakeProc::new("clients");
        proc.process(10, "gpu-app", 1, 0, 100);
        proc.process(20, "server", 1, 0, 200);

        let rows = proc.sample(0, false, vec![client(10, GPU_A, 0)]);
        assert_eq!(rows.iter().map(|row| row.pid).collect::<Vec<_>>(), [10]);
        assert_eq!(proc.sampler.tracked.len(), 1);
    }

    #[test]
    fn all_view_adds_user_processes_but_not_kernel_threads_or_zombies() {
        let mut proc = FakeProc::new("all");
        proc.process(10, "gpu-app", 1, 0, 100);
        proc.process(20, "a (b) c", 1, 0, 200);
        proc.stat(30, "kworker", 'I', 0x0020_8040, 1, 0);
        proc.write(30, "status", "Name:\tkworker\n");
        proc.stat(40, "zombie", 'Z', 0, 1, 0);
        proc.write(40, "status", "Name:\tzombie\n");

        let rows = proc.sample(0, true, vec![client(10, GPU_A, 0)]);
        assert_eq!(
            rows.iter()
                .map(|row| (row.pid, row.name.as_str(), row.gpus.len()))
                .collect::<Vec<_>>(),
            [(10, "gpu-app", 1), (20, "a (b) c", 0)]
        );
        assert_eq!(
            (
                rows[1].rss_kib,
                rows[1].swap_kib,
                rows[1].uid,
                rows[1].threads
            ),
            (Some(200), Some(7), Some(1000), Some(3))
        );
    }

    #[test]
    fn cpu_percent_needs_two_samples_and_uses_elapsed_time() {
        let mut proc = FakeProc::new("cpu");
        proc.process(20, "server", 1, 100, 200);
        assert_eq!(proc.sample(0, true, vec![])[0].cpu_percent, None);
        // Three CPU seconds in two seconds.
        proc.process(20, "server", 1, 400, 200);
        assert_eq!(proc.sample(2, true, vec![])[0].cpu_percent, Some(150.0));
        // An immediate resample keeps the last value.
        assert_eq!(proc.sample(2, true, vec![])[0].cpu_percent, Some(150.0));
        assert_eq!(proc.sample(3, true, vec![])[0].cpu_percent, Some(0.0));
    }

    #[test]
    fn cpu_percent_survives_jitter_at_the_shortest_interval() {
        let mut proc = FakeProc::new("jitter");
        let mut at = Duration::ZERO;
        let mut ticks = 0;
        proc.process(20, "server", 1, ticks, 200);
        proc.sample_at(at, true, vec![]);
        for milliseconds in [499, 450, 560, 300] {
            at += Duration::from_millis(milliseconds);
            // One full CPU, in whole 10 ms ticks.
            ticks += milliseconds / 10;
            proc.process(20, "server", 1, ticks, 200);
            let percent = proc.sample_at(at, true, vec![])[0].cpu_percent;
            assert!(
                percent.is_some_and(|percent| (97.0..=100.0).contains(&percent)),
                "{milliseconds} ms: {percent:?}"
            );
        }
    }

    #[test]
    fn an_unreadable_client_is_unknown_and_keeps_its_history() {
        let mut proc = FakeProc::new("unreadable");
        proc.process(10, "gpu-app", 1, 0, 1000);
        proc.sample(0, false, vec![client(10, GPU_A, 900)]);
        let mut unreadable = client(10, GPU_A, 0);
        unreadable.usage.gtt_kib = None;
        let rows = proc.sample(30, false, vec![unreadable]);
        assert_eq!(rows[0].gpus[0].gtt_kib, None);
        assert_eq!(rows[0].gpus[0].gtt_change_kib, None);
        let rows = proc.sample(60, false, vec![client(10, GPU_A, 950)]);
        assert_eq!(rows[0].gpus[0].gtt_change_kib, Some(50));
    }

    #[test]
    fn memory_changes_cover_growth_and_shrinkage_after_sixty_seconds() {
        let mut proc = FakeProc::new("change");
        for second in 0..60 {
            proc.process(10, "gpu-app", 1, 0, 1000 + second);
            let rows = proc.sample(second, false, vec![client(10, GPU_A, 500 - second)]);
            assert_eq!(rows[0].rss_change_kib, None, "{second}");
            assert_eq!(rows[0].gpus[0].gtt_change_kib, None, "{second}");
        }
        proc.process(10, "gpu-app", 1, 0, 3000);
        let rows = proc.sample(60, false, vec![client(10, GPU_A, 100)]);
        assert_eq!(rows[0].rss_change_kib, Some(2000));
        assert_eq!(rows[0].gpus[0].gtt_change_kib, Some(-400));
        // The baseline moves along: now it is the sample from second 5.
        let rows = proc.sample(65, false, vec![client(10, GPU_A, 100)]);
        assert_eq!(rows[0].rss_change_kib, Some(1995));
    }

    #[test]
    fn history_is_bounded_and_exited_processes_are_dropped() {
        let mut proc = FakeProc::new("bounded");
        proc.process(10, "server", 1, 0, 1000);
        for second in 0..300 {
            proc.sample(second, true, vec![]);
        }
        let longest = proc.sampler.tracked.values().map(|t| t.rss.0.len()).max();
        assert!(longest <= Some(62), "{longest:?}");

        fs::remove_dir_all(proc.root.join("10")).expect("exit");
        assert!(proc.sample(300, true, vec![]).is_empty());
        assert!(proc.sampler.tracked.is_empty());
    }

    #[test]
    fn a_reused_pid_starts_a_new_history() {
        let mut proc = FakeProc::new("reuse");
        proc.process(10, "old", 1, 0, 1000);
        proc.sample(0, true, vec![]);
        proc.process(10, "new", 99, 50, 9000);
        let rows = proc.sample(60, true, vec![]);
        assert_eq!(rows[0].name, "new");
        assert_eq!((rows[0].cpu_percent, rows[0].rss_change_kib), (None, None));
    }

    #[test]
    fn a_long_pause_is_not_a_sixty_second_baseline() {
        let mut proc = FakeProc::new("pause");
        proc.process(10, "server", 1, 0, 1000);
        proc.sample(0, true, vec![]);
        assert_eq!(proc.sample(600, true, vec![])[0].rss_change_kib, None);
    }

    #[test]
    fn one_process_on_two_gpus_has_one_rss_and_separate_gtt() {
        let mut proc = FakeProc::new("two-gpus");
        proc.process(10, "gpu-app", 1, 0, 1000);
        proc.sample(
            0,
            false,
            vec![client(10, GPU_A, 100), client(10, GPU_B, 900)],
        );
        let rows = proc.sample(
            60,
            false,
            vec![client(10, GPU_A, 150), client(10, GPU_B, 800)],
        );

        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].rss_kib, Some(1000));
        let gtt: Vec<_> = rows[0]
            .gpus
            .iter()
            .map(|usage| (usage.pci.as_str(), usage.gtt_change_kib))
            .collect();
        assert_eq!(gtt, [(GPU_A, Some(50)), (GPU_B, Some(-100))]);
    }

    #[test]
    fn unreadable_files_leave_values_unknown() {
        let mut proc = FakeProc::new("denied");
        let rows = proc.sample(0, false, vec![client(10, GPU_A, 100)]);
        assert_eq!(rows[0].name, "gpu-app");
        assert_eq!((rows[0].rss_kib, rows[0].cpu_percent), (None, None));

        proc.write(10, "status", "VmSize:\t1 kB\nVmRSS:\t5 MB\nVmSwap:\tx kB\n");
        let rows = proc.sample(1, false, vec![client(10, GPU_A, 100)]);
        assert_eq!((rows[0].rss_kib, rows[0].swap_kib), (None, None));
    }

    #[test]
    fn command_arguments_are_joined() {
        let proc = FakeProc::new("command");
        assert_eq!(read_command(&proc.root, 10), None);
        proc.write(10, "cmdline", "server\0--port\080\0");
        assert_eq!(
            read_command(&proc.root, 10).as_deref(),
            Some("server --port 80")
        );
    }
}
