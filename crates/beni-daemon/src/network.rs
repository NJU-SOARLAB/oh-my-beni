//! LAN network discovery and startup address reporting for mobile (iPhone / iPad) access.

use serde::Serialize;
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::Path;
#[cfg(not(any(target_os = "ios", target_os = "android")))]
use std::process::Command;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct LanEndpoint {
    pub ip: String,
    pub url: String,
    pub primary: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServerNetworkInfo {
    pub bind_host: String,
    pub port: u16,
    pub lan_enabled: bool,
    pub local_url: String,
    pub primary_lan_url: Option<String>,
    pub lan_urls: Vec<LanEndpoint>,
    pub hostname: Option<String>,
}

/// Returns `true` when the bind host accepts connections from other LAN devices (e.g., iPhone / iPad).
pub fn is_lan_bind_host(bind_host: &str) -> bool {
    let trimmed = bind_host.trim();
    if trimmed == "0.0.0.0" || trimmed == "::" || trimmed == "[::]" {
        return true;
    }
    match trimmed.parse::<IpAddr>() {
        Ok(ip) => !ip.is_loopback(),
        Err(_) => trimmed != "localhost",
    }
}

/// RFC 2544 benchmark range (`198.18.0.0/15`) is widely used by macOS Clash/Surge/Mihomo Fake-IP TUNs
/// and is unreachable from other devices on the Wi-Fi LAN.
fn is_proxy_fake_ip(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 198 && (b == 18 || b == 19)
}

/// Returns `true` if `ip` is a usable non-loopback, non-link-local, non-Fake-IP unicast IPv4 address.
pub fn is_usable_lan_ipv4(ip: Ipv4Addr) -> bool {
    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_link_local()
        && !ip.is_multicast()
        && !ip.is_broadcast()
        && !ip.is_documentation()
        && !is_proxy_fake_ip(ip)
}

fn is_rfc1918(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 10 || (a == 192 && b == 168) || (a == 172 && (16..=31).contains(&b))
}

/// Carrier-grade NAT / Tailscale mesh range (`100.64.0.0/10`).
fn is_cgnat(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 100 && (64..=127).contains(&b)
}

fn is_physical_iface(iface: &str) -> bool {
    let lower = iface.to_ascii_lowercase();
    iface.starts_with("en")
        || iface.starts_with("eth")
        || iface.starts_with("wl")
        || iface.starts_with("wlan")
        || lower.contains("wi-fi")
        || lower.contains("wifi")
        || lower.contains("wireless")
        || lower.contains("wlan")
        || (lower.contains("ethernet") && !lower.contains("vethernet"))
        || iface.contains("无线局域网")
        || iface.contains("以太网")
}

fn is_virtual_iface(iface: &str) -> bool {
    let lower = iface.to_ascii_lowercase();
    iface.starts_with("utun")
        || iface.starts_with("tun")
        || iface.starts_with("tap")
        || iface.starts_with("awdl")
        || iface.starts_with("llw")
        || iface.starts_with("anpi")
        || iface.starts_with("bridge")
        || iface.starts_with("docker")
        || iface.starts_with("veth")
        || iface.starts_with("lo")
        || lower.contains("vethernet")
        || lower.contains("wsl")
        || lower.contains("hyper-v")
        || lower.contains("vmware")
        || lower.contains("virtualbox")
        || lower.contains("tailscale")
        || lower.contains("clash")
        || lower.contains("mihomo")
        || lower.contains("meta")
        || lower.contains("wintun")
        || lower.contains("loopback")
}

/// Ask the OS routing table for our active outbound primary IPv4 address without sending packets.
fn probe_primary_ipv4() -> Option<Ipv4Addr> {
    for target in ["192.168.1.1:80", "10.0.0.1:80", "1.1.1.1:80", "8.8.8.8:80"] {
        if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
            if sock.connect(target).is_ok() {
                if let Ok(addr) = sock.local_addr() {
                    if let IpAddr::V4(ip) = addr.ip() {
                        if is_usable_lan_ipv4(ip) {
                            return Some(ip);
                        }
                    }
                }
            }
        }
    }
    None
}

/// Extract `(iface_name, ipv4)` pairs from `ifconfig` (macOS/BSD) or `ip -4 addr` (Linux) output.
#[cfg(any(test, target_os = "macos", target_os = "linux"))]
fn parse_iface_ipv4s_from_output(output: &str) -> Vec<(String, Ipv4Addr)> {
    let mut found = Vec::new();
    let mut current_iface = String::new();

    for line in output.lines() {
        // Header line: `en0: flags=...` (macOS) or `2: eth0: <BROADCAST...>` (Linux `ip -4 addr`)
        if !line.starts_with(' ') && !line.starts_with('\t') && !line.trim().is_empty() {
            let trimmed = line.trim();
            if let Some(colon_pos) = trimmed.find(':') {
                let first = &trimmed[..colon_pos];
                if first.chars().all(|c| c.is_ascii_digit()) {
                    // Linux `2: eth0: ...`
                    let rest = trimmed[colon_pos + 1..].trim();
                    let name = rest.split(':').next().unwrap_or("").trim();
                    current_iface = name.split('@').next().unwrap_or(name).to_string();
                } else {
                    current_iface = first.trim().to_string();
                }
            }
            continue;
        }

        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("inet ") else {
            continue;
        };
        let token = rest.split_whitespace().next().unwrap_or("");
        let ip_str = token.split('/').next().unwrap_or("");
        if let Ok(ip) = ip_str.parse::<Ipv4Addr>() {
            if is_usable_lan_ipv4(ip) {
                found.push((current_iface.clone(), ip));
            }
        }
    }
    found
}

#[cfg(any(test, target_os = "windows"))]
fn parse_windows_ipconfig_output(output: &str) -> Vec<(String, Ipv4Addr)> {
    let mut found = Vec::new();
    let mut current_iface = String::new();

    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !line.starts_with(' ') && !line.starts_with('\t') && trimmed.ends_with(':') {
            current_iface = trimmed.trim_end_matches(':').trim().to_string();
            continue;
        }
        if trimmed.contains("IPv4") {
            if let Some((_, rhs)) = trimmed.split_once(':') {
                let candidate = rhs
                    .trim()
                    .split(|c: char| !c.is_ascii_digit() && c != '.')
                    .next()
                    .unwrap_or("");
                if let Ok(ip) = candidate.parse::<Ipv4Addr>() {
                    if is_usable_lan_ipv4(ip) {
                        found.push((current_iface.clone(), ip));
                    }
                }
            }
        }
    }
    found
}

fn enumerate_interface_ipv4s() -> Vec<(String, Ipv4Addr)> {
    #[allow(unused_mut)]
    let mut ips = Vec::new();
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("ifconfig").output() {
            if out.status.success() {
                ips.extend(parse_iface_ipv4s_from_output(&String::from_utf8_lossy(&out.stdout)));
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = Command::new("ip").args(["-4", "addr", "show"]).output() {
            if out.status.success() {
                ips.extend(parse_iface_ipv4s_from_output(&String::from_utf8_lossy(&out.stdout)));
            }
        } else if let Ok(out) = Command::new("ifconfig").output() {
            if out.status.success() {
                ips.extend(parse_iface_ipv4s_from_output(&String::from_utf8_lossy(&out.stdout)));
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("ipconfig");
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                ips.extend(parse_windows_ipconfig_output(&String::from_utf8_lossy(&out.stdout)));
            }
        }
    }
    ips
}

fn detect_hostname() -> Option<String> {
    if let Ok(env_host) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        let trimmed = env_host.trim().to_string();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    {
        let mut cmd = Command::new("hostname");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
    }
    None
}

fn rank_lan_candidate(iface: &str, ip: Ipv4Addr, is_udp_primary: bool) -> (u8, u8, [u8; 4]) {
    let tier = if is_physical_iface(iface) && is_rfc1918(ip) {
        0 // Best: real Wi-Fi / Ethernet private LAN (e.g., en0 192.168.31.133)
    } else if !is_virtual_iface(iface) && is_rfc1918(ip) {
        1 // Other private LAN
    } else if is_udp_primary && is_rfc1918(ip) {
        1
    } else if is_physical_iface(iface) {
        2
    } else if is_cgnat(ip) {
        3 // Secondary: Tailscale / CGNAT overlay
    } else if !is_virtual_iface(iface) {
        4
    } else {
        5
    };
    let sub = if is_udp_primary { 0 } else { 1 };
    (tier, sub, ip.octets())
}

/// Discover all reachable LAN IPv4 addresses, prioritizing real physical Wi-Fi/Ethernet LAN IPs
/// over proxy TUNs (`198.18.0.0/15` filtered out) and VPN/Tailscale overlays (`100.64.0.0/10` secondary).
pub fn discover_lan_ipv4s() -> Vec<Ipv4Addr> {
    let udp_primary = probe_primary_ipv4();
    let mut by_ip: BTreeMap<Ipv4Addr, String> = BTreeMap::new();

    for (iface, ip) in enumerate_interface_ipv4s() {
        by_ip
            .entry(ip)
            .and_modify(|existing| {
                if !is_physical_iface(existing) && is_physical_iface(&iface) {
                    *existing = iface.clone();
                }
            })
            .or_insert(iface);
    }

    if let Some(ip) = udp_primary {
        by_ip.entry(ip).or_default();
    }

    let mut ranked: Vec<(Ipv4Addr, (u8, u8, [u8; 4]))> = by_ip
        .into_iter()
        .map(|(ip, iface)| {
            let score = rank_lan_candidate(&iface, ip, udp_primary == Some(ip));
            (ip, score)
        })
        .collect();
    ranked.sort_by_key(|(_, score)| *score);
    ranked.into_iter().map(|(ip, _)| ip).collect()
}

/// Build the live server network access snapshot returned by `GET /api/server/network` and startup logs.
pub fn build_server_network_info(bind_host: &str, port: u16) -> ServerNetworkInfo {
    let lan_enabled = is_lan_bind_host(bind_host);
    let local_url = format!("http://127.0.0.1:{port}/");

    let ips: Vec<Ipv4Addr> = if bind_host == "0.0.0.0" || bind_host == "::" || bind_host == "[::]" {
        discover_lan_ipv4s()
    } else if let Ok(IpAddr::V4(explicit)) = bind_host.parse::<IpAddr>() {
        if is_usable_lan_ipv4(explicit) {
            vec![explicit]
        } else {
            discover_lan_ipv4s()
        }
    } else {
        discover_lan_ipv4s()
    };

    let lan_urls: Vec<LanEndpoint> = ips
        .into_iter()
        .enumerate()
        .map(|(idx, ip)| LanEndpoint {
            ip: ip.to_string(),
            url: format!("http://{ip}:{port}/"),
            primary: idx == 0,
        })
        .collect();

    let primary_lan_url = if lan_enabled {
        lan_urls.first().map(|e| e.url.clone())
    } else {
        None
    };

    ServerNetworkInfo {
        bind_host: bind_host.to_string(),
        port,
        lan_enabled,
        local_url,
        primary_lan_url,
        lan_urls,
        hostname: detect_hostname(),
    }
}

/// Format a clear, human-friendly startup banner printed by `beni-daemon daemon`.
pub fn format_startup_banner(info: &ServerNetworkInfo, uds_path: &Path) -> String {
    let mut lines = Vec::new();
    lines.push("==================================================================".to_string());
    lines.push(format!(
        "  OhMyBeni Dashboard & Mobile Web App  (listening on {}:{})",
        info.bind_host, info.port
    ));
    lines.push(format!("  Local (本机):            {}", info.local_url));
    if info.lan_enabled {
        if info.lan_urls.is_empty() {
            lines.push("  LAN   (iPhone / iPad):   未检测到局域网 IPv4（连接 Wi-Fi 后刷新设置页查看）".to_string());
        } else {
            for (idx, ep) in info.lan_urls.iter().enumerate() {
                let tag = if idx == 0 {
                    "LAN   (iPhone / iPad):  "
                } else {
                    "LAN   (备用网卡):        "
                };
                lines.push(format!("  {tag} {}", ep.url));
            }
        }
        lines.push("  扫码访问:                网页右上角「设置 → 手机 / App 端」直接扫码或预览 App 端".to_string());
    } else {
        lines.push(format!(
            "  LAN   (iPhone / iPad):   未开放（当前仅本机 {}，启动时去掉 --host 或使用 --host 0.0.0.0 即支持局域网扫码）",
            info.bind_host
        ));
    }
    lines.push(format!("  ClawSpine UDS:           {}", uds_path.display()));
    lines.push("==================================================================".to_string());
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_bind_host_detection() {
        assert!(is_lan_bind_host("0.0.0.0"));
        assert!(is_lan_bind_host("::"));
        assert!(is_lan_bind_host("192.168.31.133"));
        assert!(!is_lan_bind_host("127.0.0.1"));
        assert!(!is_lan_bind_host("::1"));
        assert!(!is_lan_bind_host("localhost"));
    }

    #[test]
    fn filters_loopback_link_local_and_fake_ip_proxy_tun() {
        let sample = r#"
lo0: flags=8049<UP,LOOPBACK,RUNNING,MULTICAST> mtu 16384
	inet 127.0.0.1 netmask 0xff000000
en0: flags=8863<UP,BROADCAST,SMART,RUNNING,SIMPLEX,MULTICAST> mtu 1500
	inet 192.168.31.133 netmask 0xffffff00 broadcast 192.168.31.255
	inet 169.254.12.34 netmask 0xffff0000
utun4: flags=8051<UP,POINTOPOINT,RUNNING,MULTICAST> mtu 1500
	inet 198.19.0.1 --> 198.19.0.1 netmask 0xffff0000
utun5: flags=8051<UP,POINTOPOINT,RUNNING,MULTICAST> mtu 1280
	inet 100.85.163.64 --> 100.85.163.64 netmask 0xffc00000
2: eth0: <BROADCAST,MULTICAST,UP,LOWER_UP> mtu 1500
    inet 10.0.4.21/24 brd 10.0.4.255 scope global eth0
"#;
        let parsed = parse_iface_ipv4s_from_output(sample);
        assert_eq!(
            parsed,
            vec![
                ("en0".to_string(), Ipv4Addr::new(192, 168, 31, 133)),
                ("utun5".to_string(), Ipv4Addr::new(100, 85, 163, 64)),
                ("eth0".to_string(), Ipv4Addr::new(10, 0, 4, 21)),
            ]
        );
        // Physical Wi-Fi en0 must outrank Tailscale utun5
        assert!(
            rank_lan_candidate("en0", Ipv4Addr::new(192, 168, 31, 133), false)
                < rank_lan_candidate("utun5", Ipv4Addr::new(100, 85, 163, 64), true)
        );
    }

    #[test]
    fn banner_reports_loopback_hint_when_not_lan() {
        let info = build_server_network_info("127.0.0.1", 8765);
        assert!(!info.lan_enabled);
        assert!(info.primary_lan_url.is_none());
        let banner = format_startup_banner(&info, Path::new("/tmp/beni.sock"));
        assert!(banner.contains("http://127.0.0.1:8765/"));
        assert!(banner.contains("--host 0.0.0.0"));
    }
}
