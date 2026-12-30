//! Memory pressure, swap traffic, zram and tmpfs usage.

use std::fs;
use std::path::Path;
use std::time::Instant;

/// Mounts that commonly hold large files in RAM.
const TMPFS_PATHS: [&str; 2] = ["/tmp", "/dev/shm"];
const TMPFS_MAGIC: i64 = 0x0102_1994;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapBacking {
    Zram,
    Disk,
    Both,
}

impl SwapBacking {
    pub fn label(self) -> &'static str {
        match self {
            Self::Zram => "zram",
            Self::Disk => "disk",
            Self::Both => "zram+disk",
        }
    }
}

/// Bytes per second. Includes zram, so this is not disk I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwapRate {
    pub incoming: u64,
    pub outgoing: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tmpfs {
    pub path: &'static str,
    pub used_bytes: u64,
    pub total_bytes: u64,
}

#[derive(Default)]
pub struct MemoryActivity {
    /// PSI `some avg10`: percent of the last 10 seconds in which at least one
    /// task waited for memory.
    pub pressure: Option<f64>,
    /// `None` until two readings are available.
    pub swap_rate: Option<SwapRate>,
    pub swap_backing: Option<SwapBacking>,
    /// RAM occupied by the zram devices used for swap.
    pub zram_bytes: Option<u64>,
    pub tmpfs: Vec<Tmpfs>,
    pub(crate) previous_pages: Option<(Instant, u64, u64)>,
}

impl MemoryActivity {
    pub fn tick(&mut self) {
        self.sample(
            Path::new("/proc"),
            Path::new("/sys/block"),
            Instant::now(),
            rustix::param::page_size() as u64,
        );
        self.tmpfs = TMPFS_PATHS.into_iter().filter_map(read_tmpfs).collect();
    }

    fn sample(&mut self, proc: &Path, block: &Path, now: Instant, page_size: u64) {
        let read = |path: &str| fs::read_to_string(proc.join(path)).ok();
        self.pressure = read("pressure/memory").and_then(|text| parse_pressure(&text));

        let pages = read("vmstat").and_then(|text| parse_swap_pages(&text));
        self.swap_rate = self.previous_pages.zip(pages).and_then(
            |((then, old_in, old_out), (new_in, new_out))| {
                let seconds = now.checked_duration_since(then)?.as_secs_f64();
                // A counter that went backwards needs a new baseline.
                let rate = |old: u64, new: u64| {
                    let bytes = new.checked_sub(old)?.saturating_mul(page_size);
                    (seconds > 0.0).then(|| (bytes as f64 / seconds).round() as u64)
                };
                Some(SwapRate {
                    incoming: rate(old_in, new_in)?,
                    outgoing: rate(old_out, new_out)?,
                })
            },
        );
        self.previous_pages = pages.map(|(incoming, outgoing)| (now, incoming, outgoing));

        let swaps = read("swaps").unwrap_or_default();
        let devices = swap_devices(&swaps);
        let zram: Vec<_> = devices.iter().filter_map(|path| zram_name(path)).collect();
        self.swap_backing = match (zram.len(), devices.len()) {
            (_, 0) => None,
            (0, _) => Some(SwapBacking::Disk),
            (zram, all) if zram == all => Some(SwapBacking::Zram),
            _ => Some(SwapBacking::Both),
        };
        self.zram_bytes = (!zram.is_empty())
            .then(|| {
                zram.iter()
                    .map(|name| read_zram_bytes(&block.join(name).join("mm_stat")))
                    .sum()
            })
            .flatten();
    }
}

fn parse_pressure(text: &str) -> Option<f64> {
    text.lines()
        .find_map(|line| line.strip_prefix("some "))?
        .split_whitespace()
        .find_map(|field| field.strip_prefix("avg10="))?
        .parse()
        .ok()
        .filter(|percent| (0.0..=100.0).contains(percent))
}

fn parse_swap_pages(text: &str) -> Option<(u64, u64)> {
    let counter = |name: &str| {
        text.lines().find_map(|line| {
            let (key, value) = line.split_once(' ')?;
            (key == name).then(|| value.trim().parse().ok())?
        })
    };
    Some((counter("pswpin")?, counter("pswpout")?))
}

fn swap_devices(text: &str) -> Vec<&str> {
    text.lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().next())
        .collect()
}

fn zram_name(device: &str) -> Option<&str> {
    device
        .strip_prefix("/dev/")
        .filter(|name| name.starts_with("zram"))
}

/// `mm_stat` holds orig_data_size, compr_data_size, mem_used_total, ...
fn read_zram_bytes(mm_stat: &Path) -> Option<u64> {
    fs::read_to_string(mm_stat)
        .ok()?
        .split_whitespace()
        .nth(2)?
        .parse()
        .ok()
}

fn read_tmpfs(path: &'static str) -> Option<Tmpfs> {
    let stats = rustix::fs::statfs(path).ok()?;
    tmpfs_usage(
        path,
        i64::from(stats.f_type),
        u64::try_from(stats.f_bsize).ok()?,
        stats.f_blocks,
        stats.f_bfree,
    )
}

/// `None` when the path is not on tmpfs.
fn tmpfs_usage(
    path: &'static str,
    kind: i64,
    block_size: u64,
    blocks: u64,
    free: u64,
) -> Option<Tmpfs> {
    (kind == TMPFS_MAGIC).then(|| Tmpfs {
        path,
        used_bytes: blocks.saturating_sub(free).saturating_mul(block_size),
        total_bytes: blocks.saturating_mul(block_size),
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use super::{MemoryActivity, SwapBacking, SwapRate, TMPFS_MAGIC, parse_pressure, tmpfs_usage};

    /// Fake `/proc` and `/sys/block` trees.
    struct Fixture(PathBuf);

    impl Fixture {
        fn new(name: &str) -> Self {
            let root =
                std::env::temp_dir().join(format!("amdtop-memory-{name}-{}", std::process::id()));
            fs::create_dir_all(&root).expect("create fixture");
            Self(root)
        }

        fn write(&self, path: &str, text: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().expect("parent")).expect("create directory");
            fs::write(path, text).expect("write fixture");
        }

        fn sample(&self, memory: &mut MemoryActivity, now: Instant) {
            memory.sample(&self.0, &self.0.join("block"), now, 4096);
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn swap_rates_use_page_size_and_elapsed_time() {
        let fixture = Fixture::new("rates");
        let mut memory = MemoryActivity::default();
        let start = Instant::now();
        let mut sample = |seconds, vmstat| {
            fixture.write("vmstat", vmstat);
            fixture.sample(&mut memory, start + Duration::from_secs(seconds));
            memory.swap_rate
        };
        let rate = |incoming, outgoing| Some(SwapRate { incoming, outgoing });

        assert_eq!(sample(0, "pswpin 10\npswpout 20\n"), None);
        assert_eq!(sample(2, "pswpin 12\npswpout 20\n"), rate(4096, 0));
        // Idle is a measured zero.
        assert_eq!(sample(3, "pswpin 12\npswpout 20\n"), rate(0, 0));
        // Counter reset, then a new baseline.
        assert_eq!(sample(4, "pswpin 1\npswpout 2\n"), None);
        assert_eq!(sample(5, "pswpin 1\npswpout 3\n"), rate(0, 4096));
        // A missing reading also needs a new baseline.
        assert_eq!(sample(6, "pswpin 1\n"), None);
        assert_eq!(sample(7, "pswpin 1\npswpout 3\n"), None);
        assert_eq!(sample(8, "pswpin 2\npswpout 3\n"), rate(4096, 0));
    }

    #[test]
    fn swap_backing_and_zram_ram_come_from_active_swap_devices() {
        const HEADER: &str = "Filename Type Size Used Priority\n";
        const ZRAM: &str = "/dev/zram0 partition 100 50 100\n";
        const DISK: &str = "/dev/nvme0n1p2 partition 100 50 -1\n";
        let fixture = Fixture::new("swaps");
        fixture.write("block/zram0/mm_stat", "  1000 400 512 0 600 0 0 0 0\n");
        // Not used for swap.
        fixture.write("block/zram1/mm_stat", "9000 9000 9000 0 0 0 0 0 0\n");
        let sample = |swaps: String| {
            fixture.write("swaps", &swaps);
            let mut memory = MemoryActivity::default();
            fixture.sample(&mut memory, Instant::now());
            (memory.swap_backing, memory.zram_bytes)
        };

        assert_eq!(sample(HEADER.into()), (None, None));
        assert_eq!(
            sample(format!("{HEADER}{ZRAM}")),
            (Some(SwapBacking::Zram), Some(512))
        );
        assert_eq!(
            sample(format!("{HEADER}{DISK}/swapfile file 1 0 -2\n")),
            (Some(SwapBacking::Disk), None)
        );
        assert_eq!(
            sample(format!("{HEADER}{ZRAM}{DISK}")),
            (Some(SwapBacking::Both), Some(512))
        );
        assert_eq!(
            sample(format!("{HEADER}/dev/zram7 partition 1 0 1\n")),
            (Some(SwapBacking::Zram), None)
        );
    }

    #[test]
    fn missing_pressure_is_not_zero() {
        let fixture = Fixture::new("pressure");
        let mut memory = MemoryActivity::default();
        fixture.sample(&mut memory, Instant::now());
        assert_eq!(memory.pressure, None);

        fixture.write(
            "pressure/memory",
            "some avg10=0.00 avg60=1.00 avg300=2.00 total=5\n",
        );
        fixture.sample(&mut memory, Instant::now());
        assert_eq!(memory.pressure, Some(0.0));
    }

    #[test]
    fn pressure_is_the_some_average_over_ten_seconds() {
        let text = "full avg10=1.00 avg60=2.00\nsome avg10=3.25 avg60=4.00 total=9\n";
        assert_eq!(parse_pressure(text), Some(3.25));
        for text in ["", "full avg10=1.00", "some avg60=1.00", "some avg10=nan"] {
            assert_eq!(parse_pressure(text), None, "{text}");
        }
    }

    #[test]
    fn only_tmpfs_mounts_report_usage() {
        const BTRFS_MAGIC: i64 = 0x9123_683E;
        assert_eq!(tmpfs_usage("/tmp", BTRFS_MAGIC, 4096, 10, 7), None);
        let usage = tmpfs_usage("/tmp", TMPFS_MAGIC, 4096, 10, 7).expect("tmpfs");
        assert_eq!((usage.used_bytes, usage.total_bytes), (3 * 4096, 10 * 4096));
    }
}
