//! Auto-detection of block devices and network addresses.
//!
//! Nothing about the host is hard-coded: the spinning disk is found through
//! `/sys/block/*/queue/rotational`, the system disk through the device backing
//! `/`, and the addresses through `ip` / `tailscale`.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::config::Config;

/// Resolved block devices, as absolute paths (e.g. `/dev/sda`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Devices {
    pub hdd: String,
    pub ssd: String,
}

/// Block devices that are never physical disks.
fn is_virtual(name: &str) -> bool {
    const PREFIXES: &[&str] = &["loop", "ram", "zram", "dm-", "md", "sr", "nbd", "fd"];
    PREFIXES.iter().any(|p| name.starts_with(p))
}

/// First real disk whose `queue/rotational` flag is `1`.
pub fn first_rotational_disk(sys_block: &Path) -> Option<String> {
    let mut candidates: Vec<String> = std::fs::read_dir(sys_block)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            if is_virtual(&name) {
                return None;
            }
            let rotational = std::fs::read_to_string(e.path().join("queue/rotational")).ok()?;
            if rotational.trim() == "1" {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    candidates.sort();
    candidates.into_iter().next()
}

/// Device name backing a mount point, from `/proc/mounts` style content.
pub fn mount_source(mounts: &str, mount_point: &str) -> Option<String> {
    let mut best: Option<String> = None;
    for line in mounts.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 2 {
            continue;
        }
        if fields[0].starts_with('/') && fields[1] == mount_point {
            best = Some(fields[0].to_string());
        }
    }
    best
}

/// Walk from a partition (or disk) in `/sys/class/block` up to the whole disk.
pub fn parent_disk_name(sys_block: &Path, name: &str) -> String {
    let link = sys_block.join(name);
    if let Ok(real) = link.canonicalize() {
        // /sys/devices/.../block/sdb/sdb2 -> parent dir is the whole disk
        if let Some(parent) = real.parent().and_then(|p| p.file_name()) {
            let parent = parent.to_string_lossy().to_string();
            if !parent.is_empty() && parent != name {
                return parent;
            }
        }
    }
    strip_partition(name)
}

/// `sdb2` -> `sdb`, `nvme0n1p3` -> `nvme0n1`, `sda` -> `sda`.
pub fn strip_partition(name: &str) -> String {
    let trimmed = name.trim_end_matches(|c: char| c.is_ascii_digit());
    if trimmed.is_empty() {
        return name.to_string();
    }
    // nvme/mmcblk keep a `p` separator before the partition number
    if trimmed.ends_with('p') && trimmed.len() > 1 {
        let without_p = &trimmed[..trimmed.len() - 1];
        if without_p.chars().any(|c| c.is_ascii_digit()) {
            return without_p.to_string();
        }
    }
    trimmed.to_string()
}

/// Kernel name of a device path or `/dev/disk/by-id` symlink (`/dev/sda` -> `sda`).
pub fn kernel_name(device: &str) -> String {
    let path = Path::new(device);
    let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let name = resolved
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| device.to_string());
    strip_partition(&name)
}

fn root_disk() -> Option<String> {
    let mounts = std::fs::read_to_string("/proc/mounts").ok()?;
    for mount in ["/", "/boot", "/usr"] {
        let Some(source) = mount_source(&mounts, mount) else {
            continue;
        };
        let Some(name) = Path::new(&source).file_name().map(|n| n.to_string_lossy().to_string())
        else {
            continue;
        };
        let disk = parent_disk_name(Path::new("/sys/class/block"), &name);
        if !disk.is_empty() && !is_virtual(&disk) {
            return Some(disk);
        }
    }
    None
}

/// Resolve configured devices, falling back to autodetection.
pub fn resolve_devices(cfg: &Config) -> Devices {
    let hdd = cfg
        .hdd_device
        .clone()
        .or_else(|| first_rotational_disk(Path::new("/sys/block")).map(|d| format!("/dev/{d}")))
        .unwrap_or_else(|| "/dev/sda".to_string());
    let mut ssd = cfg
        .ssd_device
        .clone()
        .or_else(root_disk)
        .map(|d| if d.starts_with('/') { d } else { format!("/dev/{d}") })
        .unwrap_or_else(|| "/dev/sdb".to_string());
    if kernel_name(&ssd) == kernel_name(&hdd) {
        // Single-disk machine: pick any non-rotational disk for the "SSD" slot.
        let fallback = std::fs::read_dir("/sys/block").ok().and_then(|rd| {
            rd.flatten()
                .map(|e| e.file_name().to_string_lossy().to_string())
                .filter(|n| !is_virtual(n))
                .find(|n| {
                    std::fs::read_to_string(format!("/sys/block/{n}/queue/rotational"))
                        .map(|v| v.trim() == "0")
                        .unwrap_or(false)
                })
        });
        if let Some(other) = fallback {
            ssd = format!("/dev/{other}");
        }
    }
    Devices { hdd, ssd }
}

// ------------------------------------------------------------------ addresses

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NetAddrs {
    /// IPv4 of the default route interface (the LAN address).
    pub lan_ip: Option<String>,
    /// IPv4 of the `tailscale0` interface, or the output of `tailscale ip -4`.
    pub tailscale_ip: Option<String>,
    /// Interface carrying the default route.
    pub default_iface: Option<String>,
    /// All `(interface, ipv4)` pairs found on the host.
    pub ifaces: Vec<(String, String)>,
}

/// Parse `ip -4 -o addr show` output.
pub fn parse_ip_addr(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        let Some(name) = fields.get(1) else { continue };
        let Some(pos) = fields.iter().position(|f| *f == "inet") else {
            continue;
        };
        let Some(addr) = fields.get(pos + 1) else { continue };
        let ip = addr.split('/').next().unwrap_or("").to_string();
        if !ip.is_empty() && ip != "127.0.0.1" {
            out.push((name.trim_end_matches(':').to_string(), ip));
        }
    }
    out
}

/// Parse `ip route show default` output and return the `dev` interface.
pub fn parse_default_iface(text: &str) -> Option<String> {
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if let Some(pos) = fields.iter().position(|f| *f == "dev") {
            if let Some(name) = fields.get(pos + 1) {
                return Some(name.to_string());
            }
        }
    }
    None
}

fn output(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

/// Read the live addresses once; every caller caches the result.
pub fn detect_addrs() -> NetAddrs {
    let ifaces = output("ip", &["-4", "-o", "addr", "show"])
        .map(|t| parse_ip_addr(&t))
        .unwrap_or_default();
    let default_iface = output("ip", &["route", "show", "default"])
        .and_then(|t| parse_default_iface(&t))
        .or_else(|| {
            ifaces
                .iter()
                .find(|(name, _)| name.starts_with("wl") || name.starts_with("en"))
                .map(|(name, _)| name.clone())
        });
    let lan_ip = default_iface
        .as_ref()
        .and_then(|want| ifaces.iter().find(|(n, _)| n == want).map(|(_, ip)| ip.clone()))
        .or_else(|| {
            ifaces
                .iter()
                .find(|(name, ip)| name != "tailscale0" && !ip.starts_with("100."))
                .map(|(_, ip)| ip.clone())
        });
    let tailscale_ip = output("tailscale", &["ip", "-4"])
        .and_then(|t| {
            t.split_whitespace()
                .find(|ip| ip.contains('.'))
                .map(|ip| ip.to_string())
        })
        .or_else(|| {
            ifaces
                .iter()
                .find(|(name, _)| name.starts_with("tailscale"))
                .map(|(_, ip)| ip.clone())
        });
    NetAddrs { lan_ip, tailscale_ip, default_iface, ifaces }
}

/// Path helper used by the collectors.
#[allow(dead_code)] // used by the unit tests
pub fn device_path(device: &str) -> PathBuf {
    PathBuf::from(device)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("g7mon-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn make_block(root: &Path, name: &str, rotational: bool) {
        let dir = root.join(name);
        fs::create_dir_all(dir.join("queue")).unwrap();
        fs::write(dir.join("queue/rotational"), if rotational { "1\n" } else { "0\n" }).unwrap();
    }

    #[test]
    fn rotational_detection_skips_loops_and_picks_the_spinner() {
        let dir = temp_dir("rot");
        make_block(&dir, "loop0", false);
        make_block(&dir, "sdb", false);
        make_block(&dir, "sda", true);
        assert_eq!(first_rotational_disk(&dir).as_deref(), Some("sda"));
        let empty = temp_dir("rot-empty");
        assert_eq!(first_rotational_disk(&empty), None);
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(&empty);
    }

    #[test]
    fn partition_names_reduce_to_their_disk() {
        assert_eq!(strip_partition("sdb2"), "sdb");
        assert_eq!(strip_partition("nvme0n1p3"), "nvme0n1");
        assert_eq!(strip_partition("sda"), "sda");
        assert_eq!(kernel_name("/dev/sdb2"), "sdb");
        assert_eq!(kernel_name("/dev/sda"), "sda");
    }

    #[test]
    fn mounts_yield_the_root_device() {
        let mounts = "/dev/sdb2 / ext4 rw 0 0\n/dev/sda1 /srv/nas/share ext4 rw 0 0\nproc /proc proc rw 0 0\n";
        assert_eq!(mount_source(mounts, "/").as_deref(), Some("/dev/sdb2"));
        assert_eq!(mount_source(mounts, "/srv/nas/share").as_deref(), Some("/dev/sda1"));
        assert_eq!(mount_source(mounts, "/nope"), None);
    }

    #[test]
    fn ip_output_is_parsed() {
        let text = "1: lo    inet 127.0.0.1/8 scope host lo\n\
                    3: wlp0s20f3    inet 192.168.1.8/24 brd 192.168.1.255 scope global dynamic wlp0s20f3\n\
                    4: tailscale0    inet 100.64.0.9/32 scope global tailscale0\n";
        let parsed = parse_ip_addr(text);
        assert_eq!(parsed.len(), 2, "loopback is skipped: {parsed:?}");
        assert!(parsed.contains(&("wlp0s20f3".to_string(), "192.168.1.8".to_string())));
        assert!(parsed.contains(&("tailscale0".to_string(), "100.64.0.9".to_string())));
    }

    #[test]
    fn default_route_interface_is_parsed() {
        let text = "default via 192.168.1.1 dev wlp0s20f3 proto dhcp metric 600\n";
        assert_eq!(parse_default_iface(text).as_deref(), Some("wlp0s20f3"));
        assert_eq!(parse_default_iface(""), None);
    }
}
