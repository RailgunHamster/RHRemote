//! Paired-only network discovery and single-use UDP reachability tickets.
use serde_json::{Value, json};
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    net::{IpAddr, UdpSocket},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

pub struct Probe {
    socket: Option<UdpSocket>,
    tickets: Mutex<Vec<(IpAddr, Vec<u8>, Instant)>>,
}
impl Probe {
    pub fn start(listen: &str) -> Arc<Self> {
        let socket = UdpSocket::bind(listen).ok();
        if let Some(s) = &socket {
            let _ = s.set_read_timeout(Some(Duration::from_millis(250)));
        }
        let service = Arc::new(Self {
            socket,
            tickets: Mutex::new(Vec::new()),
        });
        if service.socket.is_some() {
            let weak = Arc::downgrade(&service);
            std::thread::spawn(move || {
                let mut buffer = [0u8; 128];
                while let Some(service) = weak.upgrade() {
                    let socket = service.socket.as_ref().unwrap();
                    if let Ok((length, peer)) = socket.recv_from(&mut buffer) {
                        if service.consume(peer.ip(), &buffer[..length]) {
                            let _ = socket.send_to(&buffer[..length], peer);
                        }
                    }
                }
            });
        }
        service
    }
    pub fn ticket(&self, peer: IpAddr) -> Result<Value, String> {
        let socket = self
            .socket
            .as_ref()
            .ok_or("UDP diagnostic listener unavailable")?;
        let mut random = [0u8; 16];
        rustls::crypto::ring::default_provider()
            .secure_random
            .fill(&mut random)
            .map_err(|_| "Random generator unavailable")?;
        let token = format!(
            "RHRNET1:{}",
            random
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let mut tickets = self.tickets.lock().unwrap();
        tickets.retain(|(ip, _, at)| *ip != peer && at.elapsed() < Duration::from_secs(8));
        if tickets.len() >= 32 {
            return Err("Too many pending diagnostics".into());
        }
        tickets.push((peer, token.as_bytes().to_vec(), Instant::now()));
        Ok(
            json!({"token":token,"udpPort":socket.local_addr().map_err(|e|e.to_string())?.port(),"expiresSeconds":8}),
        )
    }
    fn consume(&self, peer: IpAddr, packet: &[u8]) -> bool {
        let mut tickets = self.tickets.lock().unwrap();
        tickets.retain(|(_, _, at)| at.elapsed() < Duration::from_secs(8));
        if let Some(index) = tickets
            .iter()
            .position(|(ip, token, _)| *ip == peer && token == packet)
        {
            tickets.swap_remove(index);
            true
        } else {
            false
        }
    }
}
fn tailscale_executable() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        return std::path::PathBuf::from(
            std::env::var_os("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".into()),
        )
        .join("Tailscale/tailscale.exe");
    }
    #[cfg(target_os = "macos")]
    {
        for candidate in [
            "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
            "/opt/homebrew/bin/tailscale",
            "/usr/local/bin/tailscale",
        ] {
            let path = std::path::PathBuf::from(candidate);
            if path.is_file() {
                return path;
            }
        }
        return std::path::PathBuf::from("tailscale");
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::path::PathBuf::from("/usr/bin/tailscale")
    }
}

pub fn information() -> Value {
    let executable = tailscale_executable();
    let mut command = Command::new(executable);
    command
        .args(["status", "--json"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut value = Value::Null;
    if let Ok(mut child) = command.spawn() {
        let (tx, rx) = std::sync::mpsc::channel();
        if let Some(output) = child.stdout.take() {
            std::thread::spawn(move || {
                use std::io::Read;
                let mut data = Vec::new();
                let _ = output.take(2_000_001).read_to_end(&mut data);
                let _ = tx.send(data);
            });
        }
        let end = Instant::now() + Duration::from_secs(2);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => {
                    if let Ok(data) = rx.recv_timeout(Duration::from_millis(100)) {
                        if data.len() <= 2_000_000 {
                            value = serde_json::from_slice(&data).unwrap_or(Value::Null);
                        }
                    }
                    break;
                }
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(15)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
            }
        }
    }
    let addresses: Vec<String> = value["Self"]["TailscaleIPs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|s| s.parse::<IpAddr>().is_ok())
        .map(str::to_owned)
        .collect();
    json!({"addresses":addresses,"lanAddresses":lan_addresses(),"tailscaleRunning":value["BackendState"]=="Running","relayPolicy":"tailscale-managed","mediaUdp":"not_tested"})
}

#[derive(Clone, Debug)]
struct LanCandidate {
    ip: std::net::Ipv4Addr,
    has_gateway: bool,
    metric: u32,
    name: String,
    description: String,
}

fn is_virtual_adapter(name: &str, description: &str) -> bool {
    let lower_name = name.to_ascii_lowercase();
    let lower_desc = description.to_ascii_lowercase();
    for prefix in [
        "lo", "docker", "veth", "br-", "virbr", "vmnet", "utun", "tun", "tap", "tailscale",
        "wg", "zt", "awdl", "llw", "bridge", "anpi", "ap1",
    ] {
        if lower_name == prefix
            || (prefix.len() >= 2 && lower_name.starts_with(prefix) && {
                let rest = &lower_name[prefix.len()..];
                rest.is_empty()
                    || rest.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '-' | '_' | ' '))
            })
        {
            return true;
        }
    }
    for token in [
        "vethernet",
        "hyper-v",
        "vmware",
        "vmnet",
        "virtualbox",
        "vbox",
        "wsl",
        "tailscale",
        "radmin",
        "sstap",
        "wintun",
        "wireguard",
        "zerotier",
        "hamachi",
        "openvpn",
        "tap-windows",
        "clash",
        "mihomo",
        "sing-box",
        "loopback",
        "bluetooth",
        "virtual",
        "docker",
        "npcap",
        "km-test",
    ] {
        if lower_name.contains(token) || lower_desc.contains(token) {
            return true;
        }
    }
    false
}

fn select_lan_addresses(candidates: Vec<LanCandidate>) -> Vec<String> {
    let mut filtered: Vec<LanCandidate> = candidates
        .into_iter()
        .filter(|c| c.ip.is_private() && !is_virtual_adapter(&c.name, &c.description))
        .collect();
    filtered.sort_by_key(|c| (!c.has_gateway, c.metric, c.ip));
    let mut result = Vec::new();
    for candidate in filtered {
        let text = candidate.ip.to_string();
        if !result.contains(&text) {
            result.push(text);
            if result.len() >= 4 {
                break;
            }
        }
    }
    result
}

#[cfg(windows)]
fn lan_addresses() -> Vec<String> {
    use windows::Win32::{
        Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_SUCCESS},
        NetworkManagement::{
            IpHelper::{
                GAA_FLAG_INCLUDE_GATEWAYS, GetAdaptersAddresses, IF_TYPE_ETHERNET_CSMACD,
                IF_TYPE_IEEE80211, IP_ADAPTER_ADDRESSES_LH,
            },
            Ndis::IfOperStatusUp,
        },
        Networking::WinSock::{AF_INET, SOCKADDR_IN},
    };
    unsafe fn wide_to_string(ptr: windows::core::PWSTR) -> String {
        if ptr.is_null() {
            return String::new();
        }
        unsafe { ptr.to_string().unwrap_or_default() }
    }
    let mut size = 16384u32;
    let mut buffer = vec![0u8; size as usize];
    for _ in 0..3 {
        let status = unsafe {
            GetAdaptersAddresses(
                AF_INET.0 as u32,
                GAA_FLAG_INCLUDE_GATEWAYS,
                None,
                Some(buffer.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
                &mut size,
            )
        };
        if status == ERROR_SUCCESS.0 {
            break;
        }
        if status == ERROR_BUFFER_OVERFLOW.0 && size <= 4 * 1024 * 1024 {
            buffer.resize(size as usize, 0);
            continue;
        }
        return Vec::new();
    }
    let mut candidates = Vec::new();
    let mut current = buffer.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
    while !current.is_null() {
        let adapter = unsafe { &*current };
        if adapter.OperStatus == IfOperStatusUp
            && matches!(adapter.IfType, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)
        {
            let name = unsafe { wide_to_string(adapter.FriendlyName) };
            let description = unsafe { wide_to_string(adapter.Description) };
            let mut has_gateway = false;
            let mut gw = adapter.FirstGatewayAddress;
            while !gw.is_null() {
                let entry = unsafe { &*gw };
                if !entry.Address.lpSockaddr.is_null() {
                    let sa = unsafe { &*entry.Address.lpSockaddr };
                    if sa.sa_family == AF_INET {
                        let sin = unsafe { &*(entry.Address.lpSockaddr as *const SOCKADDR_IN) };
                        let b = unsafe { sin.sin_addr.S_un.S_un_b };
                        if [b.s_b1, b.s_b2, b.s_b3, b.s_b4] != [0, 0, 0, 0] {
                            has_gateway = true;
                            break;
                        }
                    }
                }
                gw = entry.Next;
            }
            let mut unicast = adapter.FirstUnicastAddress;
            while !unicast.is_null() {
                let entry = unsafe { &*unicast };
                if !entry.Address.lpSockaddr.is_null() {
                    let sa = unsafe { &*entry.Address.lpSockaddr };
                    if sa.sa_family == AF_INET {
                        let sin = unsafe { &*(entry.Address.lpSockaddr as *const SOCKADDR_IN) };
                        let b = unsafe { sin.sin_addr.S_un.S_un_b };
                        let ip = std::net::Ipv4Addr::new(b.s_b1, b.s_b2, b.s_b3, b.s_b4);
                        candidates.push(LanCandidate {
                            ip,
                            has_gateway,
                            metric: adapter.Ipv4Metric,
                            name: name.clone(),
                            description: description.clone(),
                        });
                    }
                }
                unicast = entry.Next;
            }
        }
        current = adapter.Next;
    }
    select_lan_addresses(candidates)
}

#[cfg(target_os = "linux")]
fn lan_addresses() -> Vec<String> {
    use std::ffi::CStr;
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    if unsafe { libc::getifaddrs(&mut list) } != 0 || list.is_null() {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    let mut current = list;
    while !current.is_null() {
        let iface = unsafe { &*current };
        let flags = iface.ifa_flags as i32;
        if (flags & libc::IFF_UP) != 0
            && (flags & libc::IFF_LOOPBACK) == 0
            && (flags & libc::IFF_POINTOPOINT) == 0
            && !iface.ifa_addr.is_null()
            && !iface.ifa_name.is_null()
        {
            let family = unsafe { (*iface.ifa_addr).sa_family as i32 };
            if family == libc::AF_INET {
                let sin = unsafe { &*(iface.ifa_addr as *const libc::sockaddr_in) };
                let ip = std::net::Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                let name = unsafe { CStr::from_ptr(iface.ifa_name) }
                    .to_string_lossy()
                    .into_owned();
                candidates.push(LanCandidate {
                    ip,
                    has_gateway: false,
                    metric: 0,
                    name,
                    description: String::new(),
                });
            }
        }
        current = iface.ifa_next;
    }
    unsafe { libc::freeifaddrs(list) };
    select_lan_addresses(candidates)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn lan_addresses() -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lan_selection_prioritizes_gateway_physical_nics_and_excludes_virtual_adapters() {
        let picked = select_lan_addresses(vec![
            LanCandidate {
                ip: "172.25.80.1".parse().unwrap(),
                has_gateway: false,
                metric: 10,
                name: "vEthernet (WSL (Hyper-V firewall))".into(),
                description: "Hyper-V Virtual Ethernet Adapter".into(),
            },
            LanCandidate {
                ip: "192.168.200.1".parse().unwrap(),
                has_gateway: false,
                metric: 15,
                name: "VMware Network Adapter VMnet8".into(),
                description: "VMware Virtual Ethernet Adapter".into(),
            },
            LanCandidate {
                ip: "10.0.0.101".parse().unwrap(),
                has_gateway: true,
                metric: 5,
                name: "SSTAP 1".into(),
                description: "TAP-Windows Adapter V9".into(),
            },
            LanCandidate {
                ip: "100.115.85.155".parse().unwrap(),
                has_gateway: false,
                metric: 5,
                name: "Tailscale".into(),
                description: "Tailscale Tunnel".into(),
            },
            LanCandidate {
                ip: "26.119.184.16".parse().unwrap(),
                has_gateway: true,
                metric: 10,
                name: "Radmin VPN".into(),
                description: "Radmin VPN".into(),
            },
            LanCandidate {
                ip: "192.168.1.50".parse().unwrap(),
                has_gateway: false,
                metric: 20,
                name: "WLAN".into(),
                description: "Intel(R) Wi-Fi 6E AX211".into(),
            },
            LanCandidate {
                ip: "192.168.0.106".parse().unwrap(),
                has_gateway: true,
                metric: 25,
                name: "以太网 2".into(),
                description: "Intel(R) Ethernet Controller (3) I225-V".into(),
            },
        ]);
        assert_eq!(picked, vec!["192.168.0.106", "192.168.1.50"]);
    }
    #[test]
    fn live_lan_addresses_are_private_ipv4_literals() {
        let addrs = lan_addresses();
        eprintln!("detected lanAddresses={addrs:?}");
        for a in &addrs {
            let ip: std::net::Ipv4Addr = a.parse().expect("valid IPv4");
            assert!(ip.is_private(), "non-private IPv4 reported: {ip}");
        }
    }
    #[test]
    fn udp_ticket_is_bound_to_source_and_single_use() {
        let probe = Probe::start("127.0.0.1:0");
        let ip = "127.0.0.1".parse().unwrap();
        let ticket = probe.ticket(ip).unwrap();
        let token = ticket["token"].as_str().unwrap().as_bytes();
        assert!(!probe.consume("127.0.0.2".parse().unwrap(), token));
        assert!(!probe.consume(ip, b"unsolicited"));
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        client
            .set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        client
            .send_to(token, format!("127.0.0.1:{}", ticket["udpPort"]))
            .unwrap();
        let mut data = [0u8; 128];
        let n = client.recv(&mut data).unwrap();
        assert_eq!(&data[..n], token);
        assert!(!probe.consume(ip, token));
    }
    #[test]
    fn diagnostics_are_bounded_and_do_not_amplify_unknown_traffic() {
        let probe = Probe::start("127.0.0.1:0");
        for i in 1..=32 {
            probe.ticket(IpAddr::from([127, 0, 0, i])).unwrap();
        }
        assert!(probe.ticket(IpAddr::from([127, 0, 0, 33])).is_err());
        assert!(!probe.consume(IpAddr::from([127, 0, 0, 1]), b"RHRNET1:wrong"));
    }
}
