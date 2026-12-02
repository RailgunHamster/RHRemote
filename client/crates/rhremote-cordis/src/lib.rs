//! Shared client extension host. Packages run in a fresh, import-free Wasm store.
//! Live streams retain their negotiated settings; this hook is consulted at admission.
mod manager;
mod package;
pub use manager::manager_url;

static ROOT: OnceLock<std::path::PathBuf> = OnceLock::new();
pub fn initialize(root: std::path::PathBuf) {
    let _ = ROOT.set(root);
}

pub fn session_rate(input: Budget) -> u32 {
    ROOT.get()
        .map_or_else(|| legacy_rate(input), |p| starting_rate(p, input))
}
mod registry;
use anyhow::{Result, bail, ensure};
use serde_json::{Value, json};
use std::{path::Path, sync::OnceLock};
use wasmi::{Config, Engine, Linker, Module, Store, StoreLimitsBuilder};

pub use package::{MAX_PACKAGE, inspect};
pub use registry::{
    Registry, activate, apply_official, deactivate, install, list, official_targets, remove,
};

pub const SERVICE: &str = "stream.start-bitrate.v1";
pub const PACKET_SERVICE: &str = "stream.packet-size.v1";
pub const SERVICES: [&str; 2] = [SERVICE, PACKET_SERVICE];
pub fn packet_size(root: &Path, input: Budget, original: u32) -> u32 {
    let packet = registry::evaluate(root, PACKET_SERVICE, input, input.ceiling)
        .ok()
        .flatten()
        .unwrap_or_else(|| embedded(PACKET_SERVICE, input).unwrap_or(original));
    if packet == 0 { original } else { packet }
}
pub fn session_packet_size(input: Budget, original: u32) -> u32 {
    ROOT.get()
        .map_or(original, |root| packet_size(root, input, original))
}
#[derive(Clone, Copy)]
pub struct Budget {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// 0 = unspecified, 1 = LAN, 2 = direct WAN, 3 = relay or unconfirmed.
    pub route: i32,
    pub ceiling: u32,
}

fn legacy_rate(input: Budget) -> u32 {
    let samples = u64::from(input.width)
        .saturating_mul(input.height.into())
        .saturating_mul(input.fps.into());
    (samples
        .saturating_mul(25)
        .div_ceil(1920 * 1080 * 30)
        .clamp(1, 25) as u32)
        .min(input.ceiling)
}

fn engine() -> &'static Engine {
    static ENGINE: OnceLock<Engine> = OnceLock::new();
    ENGINE.get_or_init(|| {
        let mut cfg = Config::default();
        cfg.consume_fuel(true);
        Engine::new(&cfg)
    })
}

fn compile(bytes: &[u8]) -> Result<Module> {
    let module = Module::new(engine(), bytes)?;
    ensure!(
        module.imports().next().is_none(),
        "模块不能导入系统或宿主函数"
    );
    Ok(module)
}

fn invoke(module: &Module, service: &str, input: Budget, grants: &[String]) -> Result<u32> {
    let geometry = grants.iter().any(|s| s == "video.geometry");
    let route = grants.iter().any(|s| s == "network.route-class");
    let limits = StoreLimitsBuilder::new()
        .instances(1)
        .memories(1)
        .memory_size(1024 * 1024)
        .tables(1)
        .table_elements(1024)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(engine(), limits);
    store.limiter(|limits| limits);
    store.set_fuel(50_000)?;
    let instance = Linker::new(engine()).instantiate_and_start(&mut store, module)?;
    let (export, min) = match service {
        SERVICE => ("rh_start_bitrate_v1", 1),
        PACKET_SERVICE => ("rh_packet_size_v1", 1024),
        _ => bail!("未知服务"),
    };
    let f = instance.get_typed_func::<(i32, i32, i32, i32, i32), i32>(&store, export)?;
    let result = f.call(
        &mut store,
        (
            if geometry { input.width as i32 } else { 0 },
            if geometry { input.height as i32 } else { 0 },
            if geometry { input.fps as i32 } else { 0 },
            if route { input.route } else { 0 },
            input.ceiling as i32,
        ),
    )?;
    ensure!(
        (service == PACKET_SERVICE && result == 0)
            || (result >= min && result as u32 <= input.ceiling),
        "模块返回值超出服务允许范围"
    );
    Ok(result as u32)
}

fn embedded(service: &str, input: Budget) -> Result<u32> {
    static RATE: OnceLock<Module> = OnceLock::new();
    static PACKET: OnceLock<Module> = OnceLock::new();
    static GRANTS: OnceLock<Vec<String>> = OnceLock::new();
    let (cell, code): (_, &[u8]) = match service {
        SERVICE => (
            &RATE,
            include_bytes!(concat!(env!("OUT_DIR"), "/official.start-bitrate.wasm")),
        ),
        PACKET_SERVICE => (
            &PACKET,
            include_bytes!(concat!(env!("OUT_DIR"), "/official.packet-size.wasm")),
        ),
        _ => bail!("未知内置服务"),
    };
    if cell.get().is_none() {
        let _ = cell.set(compile(code)?);
    }
    invoke(
        cell.get().unwrap(),
        service,
        input,
        GRANTS.get_or_init(|| vec!["video.geometry".into(), "network.route-class".into()]),
    )
}

/// No disk writes on the connection path. Missing, rejected or failing modules
/// fall back to the built-in host policy. Caller still enforces its manual cap.
pub fn starting_rate(root: &Path, input: Budget) -> u32 {
    if input.ceiling == 0 {
        return 0;
    }
    let builtin = embedded(SERVICE, input).unwrap_or_else(|_| legacy_rate(input));
    registry::evaluate(root, SERVICE, input, builtin)
        .ok()
        .flatten()
        .unwrap_or(builtin)
}

pub fn action(root: &Path, id: &str, args: &Value) -> Result<Value> {
    let string = |key: &str| {
        args[key]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("缺少参数 {key}"))
    };
    match id {
        "modules.list" => list(root),
        "modules.inspect" => inspect(string("package")?.as_bytes()),
        "modules.install" => install(
            root,
            string("package")?.as_bytes(),
            string("digest")?,
            false,
        ),
        "modules.activate" => activate(
            root,
            string("id")?,
            string("digest")?,
            serde_json::from_value(args["grants"].clone())?,
        ),
        "modules.disable" => deactivate(root, string("service")?),
        "modules.remove" => remove(root, string("id")?),
        _ => bail!("未知模块操作"),
    }
}
