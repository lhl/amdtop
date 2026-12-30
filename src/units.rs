//! Text formatting for byte counts.

const KIB: u64 = 1 << 10;
const MIB: u64 = 1 << 20;
const GIB: u64 = 1 << 30;

pub fn fmt_bytes(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.1}G", bytes as f64 / GIB as f64)
    } else {
        format!("{}M", bytes / MIB)
    }
}

pub fn fmt_rate(bytes_per_second: u64) -> String {
    if bytes_per_second < MIB {
        format!("{}K/s", bytes_per_second / KIB)
    } else {
        format!("{}/s", fmt_bytes(bytes_per_second))
    }
}

#[cfg(test)]
mod tests {
    use super::{GIB, KIB, MIB, fmt_bytes, fmt_rate};

    #[test]
    fn sizes_use_compact_binary_units() {
        assert_eq!(fmt_bytes(512 * MIB), "512M");
        assert_eq!(fmt_bytes(3 * GIB / 2), "1.5G");
        assert_eq!(fmt_rate(340 * KIB), "340K/s");
        assert_eq!(fmt_rate(2 * GIB), "2.0G/s");
    }
}
