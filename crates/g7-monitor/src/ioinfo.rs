//! `/proc` based I/O counters: network throughput and per-disk throughput.
//!
//! Both files are plain kernel counters, so polling them costs nothing and -
//! crucially - never spins up a sleeping disk (`/proc/diskstats` is served from
//! memory and does not touch the platters).

/// One interface inside `/proc/net/dev`.
#[derive(Clone, Debug, PartialEq)]
pub struct IfCounters {
    pub name: String,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
}

/// All counters of a `/proc/net/dev` snapshot.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetCounters {
    pub ifaces: Vec<IfCounters>,
}

/// One disk (or partition) inside `/proc/diskstats`.
#[derive(Clone, Debug, PartialEq)]
pub struct DiskCounters {
    pub name: String,
    pub sectors_read: u64,
    pub sectors_written: u64,
}

/// Derived network rates for one sample interval.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetRates {
    /// Interface reported as primary (default route, else busiest).
    pub iface: String,
    pub rx_bytes_per_sec: f64,
    pub tx_bytes_per_sec: f64,
    pub rx_total_bytes: u64,
    pub tx_total_bytes: u64,
    /// Every interface with traffic, busiest first.
    pub per_iface: Vec<(String, f64, f64)>,
}

impl NetRates {
    #[allow(dead_code)] // also used by the unit tests
    pub fn rx_mbps(&self) -> f64 {
        self.rx_bytes_per_sec * 8.0 / 1_000_000.0
    }

    #[allow(dead_code)] // also used by the unit tests
    pub fn tx_mbps(&self) -> f64 {
        self.tx_bytes_per_sec * 8.0 / 1_000_000.0
    }
}

/// Parse `/proc/net/dev` (two header lines, then `iface: rx_bytes ... | tx_bytes ...`).
pub fn parse_net_dev(text: &str) -> NetCounters {
    let mut ifaces = Vec::new();
    for line in text.lines() {
        let Some((name, rest)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_string();
        if name.is_empty() || name.contains('|') {
            continue;
        }
        let fields: Vec<u64> = rest
            .split_whitespace()
            .map(|v| v.parse::<u64>().unwrap_or(0))
            .collect();
        if fields.len() < 9 {
            continue;
        }
        // rx_bytes is field 0, tx_bytes is field 8 of the per-interface block
        ifaces.push(IfCounters { name, rx_bytes: fields[0], tx_bytes: fields[8] });
    }
    NetCounters { ifaces }
}

/// Parse `/proc/diskstats`; sector counts are fields 5 (read) and 9 (written).
pub fn parse_diskstat(text: &str) -> Vec<DiskCounters> {
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 10 {
            continue;
        }
        let name = fields[2].to_string();
        out.push(DiskCounters {
            name,
            sectors_read: fields[5].parse().unwrap_or(0),
            sectors_written: fields[9].parse().unwrap_or(0),
        });
    }
    out
}

fn find<'a>(counts: &'a [DiskCounters], name: &str) -> Option<&'a DiskCounters> {
    counts.iter().find(|c| c.name == name)
}

/// Read/write bytes per second for one device between two snapshots.
pub fn disk_rate(
    prev: &[DiskCounters],
    cur: &[DiskCounters],
    device: &str,
    dt: f64,
    sector_size: u64,
) -> (f64, f64) {
    if dt <= 0.0 {
        return (0.0, 0.0);
    }
    let (Some(before), Some(after)) = (find(prev, device), find(cur, device)) else {
        return (0.0, 0.0);
    };
    let read_delta = after.sectors_read.saturating_sub(before.sectors_read) as f64;
    let write_delta = after.sectors_written.saturating_sub(before.sectors_written) as f64;
    let size = sector_size.max(512) as f64;
    ((read_delta * size / dt).max(0.0), (write_delta * size / dt).max(0.0))
}

/// Bytes per second for the primary interface plus a per-interface breakdown.
pub fn net_rates(prev: &NetCounters, cur: &NetCounters, dt: f64, prefer: Option<&str>) -> NetRates {
    let mut per_iface: Vec<(String, f64, f64)> = Vec::new();
    let mut totals: Vec<(String, u64, u64)> = Vec::new();
    if dt > 0.0 {
        for after in &cur.ifaces {
            if after.name == "lo" {
                continue;
            }
            let Some(before) = prev.ifaces.iter().find(|i| i.name == after.name) else {
                continue;
            };
            let rx = after.rx_bytes.saturating_sub(before.rx_bytes) as f64 / dt;
            let tx = after.tx_bytes.saturating_sub(before.tx_bytes) as f64 / dt;
            totals.push((after.name.clone(), after.rx_bytes, after.tx_bytes));
            if rx > 0.0 || tx > 0.0 {
                per_iface.push((after.name.clone(), rx, tx));
            }
        }
    }
    per_iface.sort_by(|a, b| (b.1 + b.2).partial_cmp(&(a.1 + a.2)).unwrap_or(std::cmp::Ordering::Equal));

    let primary = prefer
        .map(|p| p.to_string())
        .filter(|p| totals.iter().any(|(n, _, _)| n == p))
        .or_else(|| totals.first().map(|(n, _, _)| n.clone()))
        .unwrap_or_default();

    let (rx, tx) = per_iface
        .iter()
        .find(|(name, _, _)| *name == primary)
        .map(|(_, rx, tx)| (*rx, *tx))
        .unwrap_or((0.0, 0.0));
    let (rx_total, tx_total) = totals
        .iter()
        .find(|(name, _, _)| *name == primary)
        .map(|(_, rx, tx)| (*rx, *tx))
        .unwrap_or((0, 0));

    NetRates {
        iface: primary,
        rx_bytes_per_sec: rx,
        tx_bytes_per_sec: tx,
        rx_total_bytes: rx_total,
        tx_total_bytes: tx_total,
        per_iface,
    }
}

/// Sector size of a block device (defaults to the kernel's 512-byte units).
pub fn sector_size(device: &str) -> u64 {
    let path = format!("/sys/block/{device}/queue/hw_sector_size");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(512)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NET_DEV: &str = "Inter-|   Receive                                                |  Transmit\n\
 face |bytes    packets errs drop fifo frame compressed multicast|bytes    packets errs drop fifo colls carrier compressed\n\
    lo:  7719842   13524    0    0    0     0          0         0  7719842   13524    0    0    0     0       0          0\n\
enp59s0:       0       0    0    0    0     0          0         0        0       0    0    0    0     0       0          0\n\
wlp0s20f3: 255307403  331422    0   78    0     0          0         0 168767973  198458    0    0    0     0       0          0\n\
tailscale0: 26727587  144179    0    0    0     0          0         0 121160084  139951    0    0    0     0       0          0\n";

    const DISKSTATS: &str = "   7       0 loop0 14 0 34 5 0 0 0 0 0 5 5 0 0 0 0 0 0\n\
   8       0 sda 1169 6966 142651 86185 0 0 0 0 0 6424 86185 0 0 0 0 0 0\n\
   8      16 sdb 38049 7579 4009068 46038 49189 159609 9669898 170090 0 65988 242384 0 0 0 0 10921 26255\n";

    #[test]
    fn net_dev_is_parsed() {
        let c = parse_net_dev(NET_DEV);
        assert_eq!(c.ifaces.len(), 4);
        let wifi = c.ifaces.iter().find(|i| i.name == "wlp0s20f3").unwrap();
        assert_eq!(wifi.rx_bytes, 255_307_403);
        assert_eq!(wifi.tx_bytes, 168_767_973);
        let ts = c.ifaces.iter().find(|i| i.name == "tailscale0").unwrap();
        assert_eq!(ts.rx_bytes, 26_727_587);
        assert_eq!(parse_net_dev("").ifaces.len(), 0, "garbage in, empty out");
    }

    #[test]
    fn diskstats_is_parsed() {
        let rows = parse_diskstat(DISKSTATS);
        assert_eq!(rows.len(), 3);
        let sdb = rows.iter().find(|r| r.name == "sdb").unwrap();
        assert_eq!(sdb.sectors_read, 4_009_068);
        assert_eq!(sdb.sectors_written, 9_669_898);
        assert_eq!(parse_diskstat("not diskstats").len(), 0);
    }

    #[test]
    fn disk_rate_uses_deltas() {
        let prev = parse_diskstat(DISKSTATS);
        let mut cur = prev.clone();
        let sdb = cur.iter_mut().find(|r| r.name == "sdb").unwrap();
        sdb.sectors_read += 2048; // 1 MiB in 512-byte sectors
        sdb.sectors_written += 1024;
        let (read, write) = disk_rate(&prev, &cur, "sdb", 2.0, 512);
        assert!((read - 524_288.0).abs() < 1.0, "read={read}");
        assert!((write - 262_144.0).abs() < 1.0, "write={write}");
        // unknown device or zero interval yields zeros
        assert_eq!(disk_rate(&prev, &cur, "sdz", 2.0, 512), (0.0, 0.0));
        assert_eq!(disk_rate(&prev, &cur, "sdb", 0.0, 512), (0.0, 0.0));
    }

    #[test]
    fn net_rates_are_per_second_and_pick_the_default_iface() {
        let prev = parse_net_dev(NET_DEV);
        let mut cur = prev.clone();
        let wifi_rx: u64;
        {
            let wifi = cur.ifaces.iter_mut().find(|i| i.name == "wlp0s20f3").unwrap();
            wifi.rx_bytes += 20_000_000;
            wifi.tx_bytes += 1_000_000;
            wifi_rx = wifi.rx_bytes;
        }
        let rates = net_rates(&prev, &cur, 2.0, Some("wlp0s20f3"));
        assert_eq!(rates.iface, "wlp0s20f3");
        assert!((rates.rx_bytes_per_sec - 10_000_000.0).abs() < 1.0);
        assert!((rates.tx_bytes_per_sec - 500_000.0).abs() < 1.0);
        assert!((rates.rx_mbps() - 80.0).abs() < 0.01, "rx_mbps={}", rates.rx_mbps());
        assert_eq!(rates.rx_total_bytes, wifi_rx);
        // loopback never shows up in the breakdown
        assert!(!rates.per_iface.iter().any(|(n, _, _)| n == "lo"));
        // an unknown preferred interface falls back to the first known one
        let other = net_rates(&prev, &cur, 2.0, Some("eth9"));
        assert_eq!(other.iface, "enp59s0");
        // no time passed -> zeros, but the interface is still named
        assert_eq!(net_rates(&prev, &cur, 0.0, Some("wlp0s20f3")).rx_bytes_per_sec, 0.0);
    }
}
