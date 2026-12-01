//! Address selection is a UUID preflight, never a replacement for paired TLS.
use rhremote_core::{
    Device, Profile,
    network::{self, EffectivePolicy},
};
use serde_json::{Value, json};
#[cfg(windows)]
use crate::transport_worker::Client as TransportClient;
#[cfg(not(windows))]
use rhremote_transport::Client as TransportClient;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::{
    net::TcpStream,
    process::{Command, Stdio},
    sync::{Mutex, mpsc},
    time::{Duration, Instant},
};

#[derive(Default)]
pub struct Network {
    pub last: Mutex<Value>,
    peers: Mutex<Option<(Instant, Value)>>,
    tunnel: Mutex<Option<TransportClient>>,
}
fn tailscale() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    let path = std::path::PathBuf::from(
        std::env::var_os("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".into()),
    )
    .join("Tailscale/tailscale.exe");
    #[cfg(not(windows))]
    let path=std::path::PathBuf::from("/usr/bin/tailscale");
    path.is_file().then_some(path)
}
fn cli_cancelable(args: &[&str],cancel:&std::sync::atomic::AtomicBool) -> Option<String> {
    if cancel.load(std::sync::atomic::Ordering::SeqCst) {return None;}
    let mut command = Command::new(tailscale()?);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command.spawn().ok()?;
    let output = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        use std::io::Read;
        let mut data = Vec::new();
        let _ = output.take(2_000_001).read_to_end(&mut data);
        let _ = tx.send(data);
    });
    let end = Instant::now() + Duration::from_millis(2600);
    loop {
        if child.try_wait().ok()?.is_some() {
            let data = rx.recv_timeout(Duration::from_millis(100)).ok()?;
            if data.len() > 2_000_000 {
                return None;
            }
            return String::from_utf8(data).ok();
        }
        if cancel.load(std::sync::atomic::Ordering::SeqCst) || Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}
fn probe_at(address: &str, uuid: &str, port: u16) -> Result<(), &'static str> {
    let authority = if address.contains(':') && !address.starts_with('[') {
        format!("[{address}]")
    } else {
        address.into()
    };
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout(Duration::from_millis(1100))
        .build();
    let response = agent
        .get(&format!(
            "http://{authority}:{port}/serverinfo?uniqueid=0123456789ABCDEF"
        ))
        .call()
        .map_err(|_| "serverinfo_unreachable")?;
    if response.status() != 200 {
        return Err("serverinfo_unreachable");
    }
    use std::io::Read;
    let mut text = String::new();
    response
        .into_reader()
        .take(65537)
        .read_to_string(&mut text)
        .map_err(|_| "invalid_response")?;
    if text.len() > 65536 {
        return Err("invalid_response");
    }
    let doc = roxmltree::Document::parse(&text).map_err(|_| "invalid_response")?;
    let found = doc
        .descendants()
        .find(|n| n.has_tag_name("uniqueid"))
        .and_then(|n| n.text())
        .ok_or("uuid_missing")?;
    if !found.eq_ignore_ascii_case(uuid) {
        return Err("uuid_mismatch");
    }
    Ok(())
}
fn checkpoint(cancel:&std::sync::atomic::AtomicBool)->Result<(),String>{if cancel.load(std::sync::atomic::Ordering::SeqCst){Err("已取消诊断".into())}else{Ok(())}}
fn diagnostic_probe_at(address:&str,uuid:&str,port:u16,cancel:std::sync::Arc<std::sync::atomic::AtomicBool>)->Result<(), &'static str>{
    let text=crate::device_lookup::server_info_at(address,port,cancel,Duration::from_millis(1100),65536).map_err(|_|"serverinfo_unreachable")?;
    if text.len()>65536{return Err("invalid_response");}
    let document=roxmltree::Document::parse(&text).map_err(|_|"invalid_response")?;
    let actual=document.descendants().find(|n|n.has_tag_name("uniqueid")).and_then(|n|n.text()).ok_or("uuid_missing")?;
    if !actual.eq_ignore_ascii_case(uuid){return Err("uuid_mismatch");}Ok(())
}
#[derive(Clone)]
struct DirectGroup {
    route: String,
    addresses: Vec<String>,
}

fn direct_groups(
    routes: &[String],
    addresses: &[String],
    failed: &[crate::recovery::FailedRoute],
) -> Vec<DirectGroup> {
    routes
        .iter()
        .filter_map(|route| {
            let addresses: Vec<_> = addresses
                .iter()
                .filter(|a| {
                    let kind = network::kind(a);
                    kind != "transport"
                        && (if kind == "tailscale" {
                            route.starts_with("tailscale")
                        } else {
                            network::address_route(a) == route
                        })
                        && !failed.iter().any(|f| f.address == **a && f.route == *route)
                })
                .cloned()
                .collect();
            (!addresses.is_empty()).then(|| DirectGroup {
                route: route.clone(),
                addresses,
            })
        })
        .collect()
}

struct DirectHit {
    route: String,
    address: String,
    path: String,
    ms: u64,
}

const ROUTE_STAGGER: Duration = Duration::from_millis(200);
const ROUTE_GRACE: Duration = Duration::from_millis(75);

fn race_direct(
    groups: Vec<DirectGroup>,
    uuid: &str,
    port: u16,
    cancel: &std::sync::atomic::AtomicBool,
    mut workers: Option<&mut Vec<std::thread::JoinHandle<()>>>,
    attempts: &mut Vec<Value>,
) -> Result<Option<DirectHit>, String> {
    use std::sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    };
    struct Stop(Arc<AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let stop = Stop(Arc::new(AtomicBool::new(false)));
    let mut paths = std::collections::HashMap::new();
    let (tx, rx) = mpsc::channel();
    let mut groups = groups.into_iter().enumerate().peekable();
    let mut earliest_launch = Instant::now();
    let mut running = 0;
    let mut best: Option<(usize, DirectHit)> = None;
    let mut choose_at: Option<Instant> = None;
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("连接已取消".into());
        }
        let now = Instant::now();
        if choose_at.is_some_and(|at| now >= at)
            || running == 0 && (best.is_some() || groups.peek().is_none())
        {
            break;
        }
        if best.is_none() && (running == 0 || now >= earliest_launch) {
            if let Some((rank, group)) = groups.next() {
                for address in group.addresses {
                    let tx = tx.clone();
                    let uuid = uuid.to_owned();
                    let route = group.route.clone();
                    let stop = stop.0.clone();
                    let path = paths
                        .entry(address.clone())
                        .or_insert_with(|| Arc::new(OnceLock::new()))
                        .clone();
                    let worker = std::thread::spawn(move || {
                        let started = Instant::now();
                        let path = if route.starts_with("tailscale") {
                            *path.get_or_init(|| {
                                let output = cli_cancelable(
                                    &[
                                        "ping",
                                        "--c",
                                        "1",
                                        "--timeout",
                                        "1s",
                                        "--until-direct=false",
                                        &address,
                                    ],
                                    &stop,
                                )
                                .unwrap_or_default();
                                if output.contains(" via DERP(")
                                    || output.contains(" via peer-relay")
                                {
                                    "relay"
                                } else if output.contains("pong from ") && output.contains(" via ")
                                {
                                    "direct"
                                } else {
                                    "unknown"
                                }
                            })
                        } else {
                            "direct"
                        };
                        let applicable = !route.starts_with("tailscale")
                            || (route == "tailscale_direct") == (path == "direct");
                        let result =
                            applicable.then(|| diagnostic_probe_at(&address, &uuid, port, stop));
                        let ms = started.elapsed().as_millis() as u64;
                        let _ = tx.send((
                            rank,
                            DirectHit {
                                route,
                                address,
                                path: path.to_owned(),
                                ms,
                            },
                            result,
                        ));
                    });
                    if let Some(list) = workers.as_deref_mut() {
                        list.push(worker);
                    }
                    running += 1;
                }
                earliest_launch = now + ROUTE_STAGGER;
            }
        }
        let mut wait = Duration::from_millis(25);
        if let Some(deadline) = choose_at {
            wait = wait.min(deadline.saturating_duration_since(Instant::now()));
        }
        if let Ok((rank, hit, result)) = rx.recv_timeout(wait) {
            running -= 1;
            if let Some(result) = result {
                attempts.push(json!({"address":hit.address,"route":hit.route,"elapsedMs":hit.ms,"ok":result.is_ok(),"error":result.err()}));
                if result.is_ok()
                    && best
                        .as_ref()
                        .is_none_or(|(old_rank, old)| (rank, hit.ms) < (*old_rank, old.ms))
                {
                    best = Some((rank, hit));
                    let grace = if rank == 0 {
                        Duration::from_millis(50)
                    } else {
                        ROUTE_GRACE
                    };
                    let deadline = Instant::now() + grace;
                    choose_at = Some(choose_at.unwrap_or(deadline).min(deadline));
                }
            }
        }
    }
    Ok(best.map(|(_, hit)| hit))
}

pub fn report_text(value: &Value) -> String {
    if value.is_null() {
        return "尚未诊断".into();
    }
    let address = value["selectedAddress"].as_str().unwrap_or("无可用地址");
    let path = match (value["route"].as_str(), value["path"].as_str()) {
        (Some("tailscale_direct"), Some("direct")) => "Tailscale 直连",
        (Some("tailscale_relay"), Some("relay")) => "Tailscale 中继",
        (Some("punch_direct"), Some("direct")) => "内置打洞直连",
        (Some("relay"), Some("relay")) => "RHRemote 中继",
        (Some("lan"), _) => "局域网",
        (Some("public_direct"), _) => "公网直连",
        _ => "路径未确认",
    };
    let udp = match value["host"]["mediaUdp"].as_str() {
        Some("reachable") => "诊断 UDP 双向可达（视频待串流确认）",
        Some("timeout") => "诊断 UDP 超时，请检查两端防火墙 / VPN 访问权限",
        _ => "视频 UDP 尚未验证",
    };
    let mut lines = vec![format!("地址：{address} · {path}"), udp.into()];
    for item in value["attempts"].as_array().into_iter().flatten() {
        lines.push(format!(
            "{}：{}（{} ms）",
            item["address"].as_str().unwrap_or(""),
            if item["ok"] == true {
                "UUID 匹配"
            } else {
                item["error"].as_str().unwrap_or("失败")
            },
            item["elapsedMs"]
        ));
    }
    for item in value["tcpPorts"].as_array().into_iter().flatten() {
        lines.push(format!(
            "TCP {}：{}",
            item["port"],
            if item["ok"] == true {
                "可达"
            } else {
                "不可达"
            }
        ));
    }
    if let Some(error) = value["hostError"].as_str() {
        lines.push(error.into());
    }
    lines.join("\n")
}
impl Network {
    pub fn release_transport(&self) {
        if let Some(client) = self.tunnel.lock().unwrap().as_mut() {
            client.stop();
        }
    }
    pub fn try_release_transport(&self) {
        if let Ok(mut slot) = self.tunnel.try_lock() {
            if let Some(client) = slot.as_mut() {
                client.stop();
            }
        }
    }
    pub fn native_environment(&self) -> (u16, String) {
        let last = self.last.lock().unwrap();
        let offset = last["policy"]["portOffset"].as_u64().unwrap_or(0) as u16;
        let id = last["policy"]["clientEndpointId"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        drop(last);
        let id = id
            .or_else(|| {
                let data = std::env::var_os("RHREMOTE_DATA_DIR")
                    .map(std::path::PathBuf::from)
                    .unwrap_or_else(|| {
                        std::path::PathBuf::from(
                            std::env::var_os("LOCALAPPDATA").unwrap_or_default(),
                        )
                        .join("RHRemote")
                    });
                rhremote_transport::key(&data.join("transport.key"))
                    .ok()
                    .map(|k| k.public().to_string())
            })
            .unwrap_or_default();
        (offset, id)
    }
    fn inventory_cancelable(&self,cancel:&std::sync::atomic::AtomicBool) -> Value {
        let mut cache = self.peers.lock().unwrap();
        if let Some((at, value)) = cache
            .as_ref()
            .filter(|(at, _)| at.elapsed() < Duration::from_secs(30))
        {
            let _ = at;
            return value.clone();
        }
        let value = cli_cancelable(&["status", "--json"],cancel)
            .and_then(|s| serde_json::from_str::<Value>(&s).ok())
            .unwrap_or(Value::Null);
        if !cancel.load(std::sync::atomic::Ordering::SeqCst) {*cache = Some((Instant::now(), value.clone()));}
        value
    }
    pub fn discovered_cancelable(&self,device:&Device,cancel:&std::sync::atomic::AtomicBool)->Vec<String>{
        let inventory = self.inventory_cancelable(cancel);
        inventory["Peer"]
            .as_object()
            .into_iter()
            .flat_map(|p| p.values())
            .filter(|peer| {
                let name = peer["HostName"].as_str().unwrap_or("");
                let dns = peer["DNSName"].as_str().unwrap_or("").trim_end_matches('.');
                name.eq_ignore_ascii_case(&device.name) || dns.eq_ignore_ascii_case(&device.name)
            })
            .flat_map(|peer| {
                peer["TailscaleIPs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
            })
            .collect()
    }
    #[cfg(test)]
    pub fn resolve(
        &self,
        device: &Device,
        profile: &Profile,
    ) -> Result<(String, EffectivePolicy), String> {
        self.resolve_excluding(
            device,
            profile,
            &[],
            &std::sync::atomic::AtomicBool::new(false),
        )
    }
    pub fn resolve_excluding(
        &self,
        device: &Device,
        profile: &Profile,
        failed: &[crate::recovery::FailedRoute],
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<(String, EffectivePolicy), String> {
        self.resolve_inner(device,profile,failed,cancel,None)
    }
    fn resolve_inner(&self,device:&Device,profile:&Profile,failed:&[crate::recovery::FailedRoute],cancel:&std::sync::atomic::AtomicBool,mut diagnostic:Option<(std::sync::Arc<std::sync::atomic::AtomicBool>,&mut Vec<std::thread::JoinHandle<()>>)>) -> Result<(String,EffectivePolicy),String>{
        let started = Instant::now();
        let proxy_settings=rhremote_core::proxy::Settings::load(&crate::proxy::data_directory()?)?;
        let upstream_proxy=proxy_settings.for_scope("remote");
        let mut candidates = network::addresses(&device.address, &device.addresses)?;
        candidates.retain(|a| upstream_proxy.is_some()&&network::transport_id(a).is_some() || upstream_proxy.is_none()&&network::accepts(&profile.network_mode, a));
        if upstream_proxy.is_some()&&!candidates.iter().any(|a|network::transport_id(a).is_some()){return Err("远程代理需要此设备的 RHRemote 中继身份，请先在可达网络刷新设备".into());}
        let mut attempts = Vec::new();
        let mut tailnet_loaded = false;
        let proxy_routes=vec!["relay".to_string()];
        let routes = if upstream_proxy.is_some(){&proxy_routes}else{&profile.route_order};
        let mut consumed = 0;
        for (index, route) in routes.iter().enumerate() {
            if index < consumed {continue;}
            if upstream_proxy.is_some()&&route!="relay"{continue;}
            if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("连接已取消".into());
            }
            // A reachable LAN route must not wait for the Tailscale CLI.
            if route.starts_with("tailscale") && !tailnet_loaded {
                tailnet_loaded = true;
                if !candidates.iter().any(|a| network::kind(a) == "tailscale") {
                    for address in self.discovered_cancelable(device,cancel) {
                        if candidates.len() < network::MAX_ADDRESSES
                            && !candidates.contains(&address)
                            && network::accepts(&profile.network_mode, &address)
                        {
                            candidates.push(address);
                        }
                    }
                }
            }
            if matches!(route.as_str(), "punch_direct" | "relay") {
                for address in candidates
                    .iter()
                    .filter(|a| network::transport_id(a).is_some())
                {
                    if failed
                        .iter()
                        .any(|f| f.route == *route && f.address == *address)
                    {
                        continue;
                    }
                    let attempt = Instant::now();
                    let id = network::transport_id(address).unwrap();
                    let result = (|| -> Result<_, String> {
                        let mut slot = self.tunnel.lock().unwrap();
                        if slot.is_none() {
                            *slot =
                                Some(TransportClient::new().map_err(|e| e.to_string())?);
                        }
                        let data=crate::proxy::data_directory()?;
                        slot.as_mut().unwrap().set_upstream_proxy(upstream_proxy.clone()).map_err(|e|e.to_string())?;
                        let info = slot
                            .as_mut()
                            .unwrap()
                            .start_cancelable(
                                &data.join("transport.key"),
                                rhremote_transport::Address {
                                    endpoint_id: id.into(),
                                    relay_url: profile.relay_url.clone(),
                                },
                                route == "relay",
                                cancel,
                            )
                            .map_err(|e| e.to_string())?;
                        if route == "punch_direct" && info.path != "direct" {
                            return Err("打洞未形成直连，保留后续中继回退".into());
                        }
                        if let Some((cancel,_))=&diagnostic {diagnostic_probe_at(&info.address,&device.uuid,47989+info.port_offset,cancel.clone()).map_err(str::to_owned)?;}
                        else {probe_at(&info.address, &device.uuid, 47989 + info.port_offset).map_err(str::to_owned)?;}
                        let mut policy = network::policy_for_route(profile,address,Some(route));
                        policy.network = "transport".into();
                        policy.packet_size = 1024;
                        policy.port_offset = info.port_offset;
                        policy.client_endpoint_id = info.endpoint_id.clone();
                        Ok((info, policy))
                    })();
                    attempts.push(json!({"address":address,"route":route,"ok":result.is_ok(),"elapsedMs":attempt.elapsed().as_millis() as u64,"error":result.as_ref().err()}));
                    if let Ok((info, policy)) = result {
                        *self.last.lock().unwrap() = json!({"uuid":device.uuid,"selectedAddress":info.address,"remoteAddress":address,"route":route,"path":info.path,"rttMs":info.rtt_ms,"policy":policy,"routeOrder":profile.route_order,"attempts":attempts,"elapsedMs":started.elapsed().as_millis() as u64,"mediaUdp":"not_tested"});
                        return Ok((info.address, policy));
                    }
                }
                continue;
            }
            // A tunnel creates a live endpoint. Never cross that priority barrier with a launch.
            let mut end = index + 1;
            while end < routes.len() {
                let next = &routes[end];
                if matches!(next.as_str(),"relay"|"punch_direct") && candidates.iter().any(|a|
                    network::transport_id(a).is_some() && !failed.iter().any(|f| f.address==*a && f.route==*next)) {break;}
                if next.starts_with("tailscale") && !tailnet_loaded && !candidates.iter().any(|a| network::kind(a)=="tailscale") {break;}
                end += 1;
            }
            consumed = end;
            let groups = direct_groups(&routes[index..end], &candidates, failed);
            let pending = diagnostic.as_mut().map(|(_, workers)| &mut **workers);
            if let Some(hit) = race_direct(groups, &device.uuid, 47989, cancel, pending, &mut attempts)? {
                let route = hit.route.as_str();
                let policy = network::policy_for_route(profile,&hit.address,Some(route));
                *self.last.lock().unwrap() = json!({"uuid":device.uuid,"selectedAddress":hit.address,"route":route,"path":hit.path,"preflightMs":hit.ms,"policy":policy,"routeOrder":profile.route_order,"attempts":attempts,"elapsedMs":started.elapsed().as_millis() as u64,"mediaUdp":"not_tested"});
                return Ok((hit.address, policy));
            }
        }
        *self.last.lock().unwrap() = json!({"uuid":device.uuid,"attempts":attempts,"routeOrder":profile.route_order,"path":"unknown","elapsedMs":started.elapsed().as_millis() as u64,"mediaUdp":"not_tested"});
        Err(if failed.is_empty() {
            "已启用的连接路径均不可达或 UUID 不符；请打开连接设置 → 网络 → 诊断"
        } else {
            "本轮媒体连接失败，已无可用的备用线路；请查看网络诊断"
        }.into())
    }
    pub(crate) fn diagnose_cancelable(&self,device:&Device,profile:&Profile,cancel:std::sync::Arc<std::sync::atomic::AtomicBool>,pending:&mut Vec<std::thread::JoinHandle<()>>)->Result<Value,String>{
        *self.last.lock().unwrap()=json!({"uuid":device.uuid,"attempts":[],"mediaUdp":"not_tested"});
        let _=self.resolve_inner(device,profile,&[],&cancel,Some((cancel.clone(),pending)));
        checkpoint(&cancel)?;
        let mut result=self.last.lock().unwrap().clone();
        if let Some(address)=result["selectedAddress"].as_str().map(str::to_owned){
            let mut ports=Vec::new();let offset=result["policy"]["portOffset"].as_u64().unwrap_or(0) as u16;
            for port in [47984u16,47989,47995,48010]{
                checkpoint(&cancel)?;let start=Instant::now();
                let name=address.trim_matches(['[',']']).to_owned();
                let addresses=crate::device_lookup::resolve_cancelable(&name,port+offset,&cancel,Duration::from_millis(500)).unwrap_or_default();
                let ok=addresses.into_iter().take(2).any(|a|!cancel.load(std::sync::atomic::Ordering::SeqCst)&&TcpStream::connect_timeout(&a,Duration::from_millis(500)).is_ok());
                ports.push(json!({"port":port,"ok":ok,"elapsedMs":start.elapsed().as_millis() as u64}));
            }
            result["tcpPorts"]=json!(ports);checkpoint(&cancel)?;
            if network::kind(&address)=="tailscale"{
                if let Some(output)=cli_cancelable(&["ping","--c=1","--timeout=2s","--until-direct=false",&address],&cancel){
                    result["path"]=json!(if output.contains(" via DERP(")||output.contains(" via peer-relay"){"relay"}else if output.contains(" via ")&&output.contains("pong from "){"direct"}else{"unknown"});
                    result["pathEvidence"]=json!("tailscale ping; time of diagnosis only, may change");
                }
            }
        }
        checkpoint(&cancel)?;Ok(result)
    }
    pub(crate) fn release_diagnostic(&self)->Result<(),String>{
        let mut slot=self.tunnel.lock().unwrap();
        if let Some(client)=slot.as_mut(){
            #[cfg(windows)] client.stop_confirmed()?;
            #[cfg(not(windows))] client.stop();
        }
        *slot=None;Ok(())
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn staggered_probes_prefer_ready_priority_but_skip_a_stalled_route() {
        use std::sync::atomic::AtomicBool;
        for preferred_answers in [false, true] {
            let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
            let port = server.server_addr().to_ip().unwrap().port();
            let groups = ["lan", "public_direct"].map(|route| DirectGroup {
                route: route.into(), addresses: vec!["127.0.0.1".into()],
            });
            let responder = std::thread::spawn(move || {
                let receive = || server.recv_timeout(Duration::from_secs(3)).unwrap().unwrap();
                let first = receive();
                let next = receive();
                let xml = || tiny_http::Response::from_string("<root><uniqueid>host</uniqueid></root>");
                next.respond(xml()).unwrap();
                if preferred_answers {first.respond(xml()).unwrap();}
                else {std::thread::sleep(Duration::from_millis(250));drop(first);}
            });
            let mut workers = Vec::new();
            let result = race_direct(groups.into(), "host", port, &AtomicBool::new(false),
                Some(&mut workers), &mut Vec::new()).unwrap().unwrap();
            assert_eq!(result.route, if preferred_answers {"lan"} else {"public_direct"});
            responder.join().unwrap();
            for worker in workers {worker.join().unwrap();}
        }
    }

    #[test]
    fn direct_wave_filters_disabled_tunnels_and_failed_identities() {
        let routes = ["public_direct","lan","relay"].map(str::to_string);
        let addresses = ["192.168.0.1","1.2.3.4","100.100.100.100"].map(str::to_string);
        let failed = [crate::recovery::FailedRoute {route:"lan".into(),address:addresses[0].clone()}];
        let groups=direct_groups(&routes,&addresses,&failed);
        assert_eq!(groups.len(),1);
        assert_eq!(groups[0].addresses,["1.2.3.4"]);
    }

    #[test]
    fn diagnostic_body_cancellation_keeps_its_worker_owned_until_the_bounded_read_ends(){
        use std::io::{Read,Write};use std::net::TcpListener;use std::sync::{Arc,atomic::{AtomicBool,Ordering}};
        let listener=TcpListener::bind("127.0.0.1:0").unwrap();let port=listener.local_addr().unwrap().port();let(entered,started)=mpsc::channel();
        let server=std::thread::spawn(move||{let(mut socket,_)=listener.accept().unwrap();socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();let mut bytes=Vec::new();while !bytes.ends_with(b"\r\n\r\n"){let mut byte=[0];socket.read_exact(&mut byte).unwrap();bytes.push(byte[0]);assert!(bytes.len()<4096);}socket.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 64\r\n\r\n").unwrap();socket.flush().unwrap();entered.send(()).unwrap();let mut byte=[0];assert_eq!(socket.read(&mut byte).unwrap(),0);});
        let cancel=Arc::new(AtomicBool::new(false));let worker={let cancel=cancel.clone();std::thread::spawn(move||diagnostic_probe_at("127.0.0.1","fixture",port,cancel))};started.recv_timeout(Duration::from_secs(2)).unwrap();cancel.store(true,Ordering::SeqCst);let before=Instant::now();assert!(worker.join().unwrap().is_err());assert!(before.elapsed()<Duration::from_millis(1800),"The diagnostic body outlived its 1100ms read budget");server.join().unwrap();
    }
    #[test]
    fn exhausted_media_routes_are_not_reported_as_an_identity_failure() {
        let device=Device{uuid:"host".into(),name:"fixture".into(),display_name:String::new(),
            address:"192.168.10.20".into(),addresses:vec![],online:true,paired:true,is_self:false};
        let profile=Profile{route_order:vec!["lan".into()],..Default::default()};
        let network=Network::default();
        let error=network.resolve_excluding(&device,&profile,
            &[crate::recovery::FailedRoute{route:"lan".into(),address:device.address.clone()}],
            &std::sync::atomic::AtomicBool::new(false)).unwrap_err();
        assert!(error.contains("媒体连接失败"));
        assert!(!error.contains("UUID"));
        assert_eq!(network.last.lock().unwrap()["attempts"],json!([]));
    }
    #[test]
    fn refuses_another_sunshine_identity_and_reports_no_media_claim() {
        // Invalid host is rejected before networking, including URL injection.
        let d = Device {
            uuid: "host".into(),
            name: "fixture".into(),
            display_name: String::new(),
            address: "http://127.0.0.1".into(),
            addresses: vec![],
            online: false,
            paired: false,
            is_self: false,
        };
        assert!(Network::default().resolve(&d, &Profile::default()).is_err());
    }
    #[test]
    fn probes_refuse_uuid_mismatch_redirects_and_oversized_responses() {
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let worker = std::thread::spawn(move || {
            let bodies = [
                "<root><uniqueid>other</uniqueid></root>".into(),
                "<root><uniqueid>HOST</uniqueid></root>".into(),
                "x".repeat(65537),
            ];
            for body in bodies {
                server
                    .recv()
                    .unwrap()
                    .respond(tiny_http::Response::from_string(body))
                    .unwrap();
            }
            server
                .recv()
                .unwrap()
                .respond(tiny_http::Response::empty(302).with_header(
                    tiny_http::Header::from_bytes("Location", "http://127.0.0.1:1/").unwrap(),
                ))
                .unwrap();
        });
        assert_eq!(probe_at("127.0.0.1", "host", port), Err("uuid_mismatch"));
        assert_eq!(probe_at("127.0.0.1", "host", port), Ok(()));
        assert_eq!(probe_at("127.0.0.1", "host", port), Err("invalid_response"));
        assert_eq!(
            probe_at("127.0.0.1", "host", port),
            Err("serverinfo_unreachable")
        );
        worker.join().unwrap();
    }
}
