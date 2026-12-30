//! CPU utilization (/proc/stat) + system memory/load (/proc/meminfo, /proc/loadavg).

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::time::Instant;

use crate::memory::MemoryActivity;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Core {
    pub id: usize,
    pub percent: f64,
}

#[derive(Default)]
pub struct CpuSampler {
    prev_total: u64,
    prev_idle: u64,
    prev_cores: HashMap<usize, (u64, u64)>,
    pub cpu_percent: f64,
    pub cores: Vec<Core>,
    last: Option<Instant>,
}

fn parse_cpu_line(line: &str) -> Option<(u64, u64)> {
    let mut count = 0;
    let mut total = 0_u64;
    let mut idle = 0_u64;
    let mut guest = 0_u64;
    let mut guest_nice = 0_u64;

    for (index, field) in line.split_whitespace().skip(1).enumerate() {
        let value = field.parse::<u64>().ok()?;
        count += 1;
        total = total.saturating_add(value);
        match index {
            3 | 4 => idle = idle.saturating_add(value),
            8 => guest = value,
            9 => guest_nice = value,
            _ => {}
        }
    }
    if count < 4 {
        return None;
    }

    // guest/guest_nice are already counted in user/nice; avoid double count.
    Some((total.saturating_sub(guest).saturating_sub(guest_nice), idle))
}

impl CpuSampler {
    pub fn is_measured(&self) -> bool {
        self.prev_total > 0
    }

    pub fn tick(&mut self) {
        let now = Instant::now();
        if self.last.is_none() {
            self.prime();
            self.last = Some(now);
            return;
        }
        if let Some(prev) = self.last
            && now.duration_since(prev).as_millis() < 200
        {
            return;
        }
        self.prime();
        self.last = Some(now);
    }

    fn prime(&mut self) {
        let Ok(content) = fs::read_to_string("/proc/stat") else {
            return;
        };
        let mut lines = content.lines();
        if let Some(first) = lines.next()
            && let Some((total, idle)) = parse_cpu_line(first)
        {
            let dt = total.saturating_sub(self.prev_total);
            let di = idle.saturating_sub(self.prev_idle);
            if dt > 0 {
                self.cpu_percent = ((1.0 - di as f64 / dt as f64) * 100.0).clamp(0.0, 100.0);
            }
            self.prev_total = total;
            self.prev_idle = idle;
        }
        self.update_cores(lines);
    }

    fn update_cores<'a>(&mut self, lines: impl Iterator<Item = &'a str>) {
        let previous = std::mem::take(&mut self.prev_cores);
        self.cores.clear();
        for line in lines {
            let Some(id) = core_id(line) else { continue };
            let Some((total, idle)) = parse_cpu_line(line) else {
                continue;
            };
            let (prev_total, prev_idle) = previous.get(&id).copied().unwrap_or((total, idle));
            let delta_total = total.saturating_sub(prev_total);
            let delta_idle = idle.saturating_sub(prev_idle);
            let percent = if delta_total > 0 {
                ((1.0 - delta_idle as f64 / delta_total as f64) * 100.0).clamp(0.0, 100.0)
            } else {
                0.0
            };

            self.prev_cores.insert(id, (total, idle));
            self.cores.push(Core { id, percent });
        }
    }
}

/// `cpu12 ...` -> 12. Offline CPUs are missing from `/proc/stat`.
fn core_id(line: &str) -> Option<usize> {
    line.split_whitespace()
        .next()?
        .strip_prefix("cpu")?
        .parse()
        .ok()
}

/// Read the CPU model name from /proc/cpuinfo (first "model name" line).
pub fn cpu_model() -> String {
    if let Ok(s) = fs::read_to_string("/proc/cpuinfo") {
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("model name")
                && let Some(v) = rest.split(':').nth(1)
            {
                return v.trim().to_string();
            }
        }
    }
    "CPU".to_string()
}

/// `None` when a file or field cannot be read.
#[derive(Default)]
pub struct SystemMem {
    pub mem_total_kb: Option<u64>,
    pub mem_avail_kb: Option<u64>,
    pub swap_total_kb: Option<u64>,
    pub swap_free_kb: Option<u64>,
    pub shared_kb: Option<u64>,
    pub cached_kb: Option<u64>,
    pub dirty_kb: Option<u64>,
    /// Over 1, 5, and 15 minutes.
    pub load: Option<[f64; 3]>,
    pub activity: MemoryActivity,
}

impl SystemMem {
    pub fn tick(&mut self) {
        self.read(Path::new("/proc"));
        self.activity.tick();
    }

    fn read(&mut self, proc: &Path) {
        let text = |name: &str| fs::read_to_string(proc.join(name)).unwrap_or_default();
        self.update_meminfo(&text("meminfo"));
        self.load = parse_loadavg(&text("loadavg"));
    }

    fn update_meminfo(&mut self, contents: &str) {
        let field = |name: &str| {
            contents.lines().find_map(|line| {
                let (key, value) = line.split_once(':')?;
                (key == name).then(|| value.split_whitespace().next()?.parse().ok())?
            })
        };
        self.mem_total_kb = field("MemTotal");
        self.mem_avail_kb = field("MemAvailable");
        self.swap_total_kb = field("SwapTotal");
        self.swap_free_kb = field("SwapFree");
        self.shared_kb = field("Shmem");
        self.cached_kb = field("Cached");
        self.dirty_kb = field("Dirty");
    }

    pub fn mem_used_kb(&self) -> Option<u64> {
        Some(self.mem_total_kb?.saturating_sub(self.mem_avail_kb?))
    }

    pub fn swap_used_kb(&self) -> Option<u64> {
        Some(self.swap_total_kb?.saturating_sub(self.swap_free_kb?))
    }

    pub fn mem_used_pct(&self) -> Option<f64> {
        Some(percent(self.mem_used_kb()?, self.mem_total_kb?))
    }

    pub fn swap_used_pct(&self) -> Option<f64> {
        Some(percent(self.swap_used_kb()?, self.swap_total_kb?))
    }
}

fn percent(used: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        used as f64 / total as f64 * 100.0
    }
}

fn parse_loadavg(contents: &str) -> Option<[f64; 3]> {
    let mut fields = contents.split_whitespace().map(|value| value.parse().ok());
    Some([fields.next()??, fields.next()??, fields.next()??])
}

#[cfg(test)]
mod tests {
    use super::{Core, CpuSampler, SystemMem, parse_cpu_line, parse_loadavg};

    #[test]
    fn cores_keep_their_ids_when_one_goes_offline() {
        let mut sampler = CpuSampler::default();
        sampler.update_cores(["cpu0 0 0 0 100", "cpu1 0 0 0 100", "cpu2 50 0 0 50"].into_iter());
        sampler.update_cores(["cpu0 0 0 0 200", "cpu2 100 0 0 100", "intr 1 2"].into_iter());

        assert_eq!(
            sampler.cores,
            [
                Core {
                    id: 0,
                    percent: 0.0
                },
                Core {
                    id: 2,
                    percent: 50.0
                }
            ]
        );
    }

    #[test]
    fn parse_cpu_line_counts_idle_and_excludes_guest_times() {
        let (total, idle) =
            parse_cpu_line("cpu 100 20 30 400 50 6 7 8 9 10").expect("valid aggregate CPU line");

        assert_eq!(total, 621);
        assert_eq!(idle, 450);
    }

    #[test]
    fn parse_cpu_line_rejects_incomplete_or_invalid_data() {
        assert_eq!(parse_cpu_line("cpu 1 2 3"), None);
        assert_eq!(parse_cpu_line("cpu 1 2 invalid 4"), None);
    }

    #[test]
    fn system_memory_parsers_update_known_fields() {
        let mut memory = SystemMem::default();
        memory.update_meminfo(
            "MemTotal: 1048576 kB\nMemAvailable: 262144 kB\n\
             SwapTotal: 524288 kB\nSwapFree: 131072 kB\nIgnored: 99 kB\n\
             Cached: 7 kB\nShmem: 5 kB\nDirty: 3 kB\n",
        );

        assert_eq!(memory.mem_total_kb, Some(1_048_576));
        assert_eq!(memory.mem_avail_kb, Some(262_144));
        assert_eq!(memory.swap_total_kb, Some(524_288));
        assert_eq!(memory.swap_free_kb, Some(131_072));
        assert_eq!(
            (memory.cached_kb, memory.shared_kb, memory.dirty_kb),
            (Some(7), Some(5), Some(3))
        );
        assert_eq!(memory.mem_used_pct(), Some(75.0));
        assert_eq!(memory.swap_used_pct(), Some(75.0));
    }

    #[test]
    fn load_averages_need_all_three_values() {
        assert_eq!(
            parse_loadavg("1.25 2.50 3.75 1/100 123\n"),
            Some([1.25, 2.5, 3.75])
        );
        assert_eq!(parse_loadavg("invalid 4.0 5.0"), None);
        assert_eq!(parse_loadavg("1.0 2.0"), None);
    }

    #[test]
    fn missing_memory_readings_are_unknown_and_independent() {
        let proc = std::env::temp_dir().join(format!("amdtop-mem-{}", std::process::id()));
        std::fs::create_dir_all(&proc).expect("create fixture");
        let write = |name: &str, text: &str| {
            std::fs::write(proc.join(name), text).expect("write fixture");
        };
        write(
            "meminfo",
            "MemTotal: 2048 kB\nMemAvailable: 512 kB\nSwapTotal: 8 kB\nSwapFree: 8 kB\n",
        );
        let mut memory = SystemMem::default();
        memory.read(&proc);
        // No loadavg, but memory is known.
        assert_eq!((memory.load, memory.mem_used_kb()), (None, Some(1536)));

        // A field that goes away does not keep its last value.
        write("meminfo", "MemTotal: 2048 kB\nMemFree: 9 kB\n");
        write("loadavg", "1 2 3 1/1 1\n");
        memory.read(&proc);
        std::fs::remove_dir_all(&proc).expect("remove fixture");
        assert_eq!(memory.load, Some([1.0, 2.0, 3.0]));
        assert_eq!(memory.mem_total_kb, Some(2048));
        assert_eq!((memory.mem_avail_kb, memory.mem_used_pct()), (None, None));
        assert_eq!((memory.swap_total_kb, memory.swap_used_pct()), (None, None));
    }

    #[test]
    fn memory_percentages_are_bounded() {
        let memory = SystemMem {
            mem_total_kb: Some(10),
            mem_avail_kb: Some(20),
            swap_total_kb: Some(10),
            swap_free_kb: Some(20),
            ..SystemMem::default()
        };
        assert_eq!(memory.mem_used_pct(), Some(0.0));
        assert_eq!(memory.swap_used_pct(), Some(0.0));
    }
}
