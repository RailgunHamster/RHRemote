use super::*;
#[cfg(test)]
#[path = "official_tests.rs"]
mod official_tests;
use crate::package::{Verified, verify};
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    sync::{Arc, Mutex},
};

#[derive(Default, Serialize, Deserialize)]
pub struct Registry {
    modules: BTreeMap<String, Installed>,
    active: BTreeMap<String, String>,
    #[serde(default)]
    hidden: std::collections::BTreeSet<String>,
    #[serde(default)]
    chosen: std::collections::BTreeSet<String>,
}
const BUILTINS: [(&str, &str); 2] = [
    ("official.start-bitrate", SERVICE),
    ("official.packet-size", PACKET_SERVICE),
];
fn targets(state: &Registry) -> Vec<String> {
    let mut ids = std::collections::BTreeSet::new();
    for (id, _) in BUILTINS {
        if !state.hidden.contains(id) {
            ids.insert(id.to_owned());
        }
    }
    ids.extend(
        state
            .modules
            .keys()
            .filter(|id| id.starts_with("official."))
            .cloned(),
    );
    ids.into_iter().collect()
}
pub fn official_targets(root: &Path) -> Result<Vec<String>> {
    Ok(targets(&load(root)?))
}
pub fn apply_official(root: &Path, expected_id: &str, bytes: &[u8]) -> Result<Value> {
    apply_with_key(root, expected_id, bytes, crate::package::OFFICIAL_KEY)
}
fn apply_with_key(root: &Path, expected_id: &str, bytes: &[u8], key: &[u8]) -> Result<Value> {
    let module = crate::package::verify_with_key(bytes, key)?;
    ensure!(
        module.official && module.id == expected_id,
        "通道与签名模块不匹配"
    );
    if let Some((_, service)) = BUILTINS.iter().find(|(id, _)| *id == expected_id) {
        ensure!(module.service == *service, "官方模块服务不匹配");
    }
    persist_module(root, bytes, module, true, key)
}
#[derive(Serialize, Deserialize)]
struct Installed {
    package: String,
    grants: Vec<String>,
    digest: String,
}
fn load(root: &Path) -> Result<Registry> {
    let file = match File::open(root.join("modules-v1.json")) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Registry::default()),
        Err(e) => return Err(e.into()),
    };
    let mut data = Vec::new();
    file.take(2_000_001).read_to_end(&mut data)?;
    ensure!(data.len() <= 2_000_000, "模块索引超出限制");
    Ok(serde_json::from_slice(&data)?)
}
fn change(root: &Path, op: impl FnOnce(&mut Registry) -> Result<Value>) -> Result<Value> {
    fs::create_dir_all(root)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("modules.lock"))?;
    FileExt::lock_exclusive(&lock)?;
    let mut state = load(root)?;
    let previous = serde_json::to_vec(&state)?;
    let result = op(&mut state)?;
    let bytes = serde_json::to_vec(&state)?;
    if bytes == previous {
        return Ok(result);
    }
    ensure!(bytes.len() <= 2_000_000, "模块存储已满");
    let mut temp = tempfile::NamedTempFile::new_in(root)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(root.join("modules-v1.json"))?;
    Ok(result)
}
pub fn list(root: &Path) -> Result<Value> {
    let state = load(root)?;
    let modules = state
        .modules
        .values()
        .map(|entry| {
            let mut value = verify(entry.package.as_bytes())?.info();
            value["grants"] = json!(&entry.grants);
            Ok(value)
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({"abi":1,"active":state.active,"modules":modules,"services":SERVICES}))
}
/// Automatic updates may only target the built-in publisher and may never add a grant.
pub fn install(root: &Path, bytes: &[u8], expected: &str, automatic: bool) -> Result<Value> {
    let v = verify(bytes)?;
    ensure!(v.hash == expected, "模块内容已变化，请重新确认");
    ensure!(!automatic || v.official, "自动更新只接受官方签名");
    persist_module(root, bytes, v, automatic, crate::package::OFFICIAL_KEY)
}
fn persist_module(
    root: &Path,
    bytes: &[u8],
    v: Verified,
    automatic: bool,
    key: &[u8],
) -> Result<Value> {
    let package = std::str::from_utf8(bytes)?.to_owned();
    change(root, |s| {
        if automatic {
            ensure!(targets(s).contains(&v.id), "已取消该模块更新");
        } else {
            s.hidden.remove(&v.id);
        }
        let mut grants = Vec::new();
        if let Some(old) = s.modules.get(&v.id) {
            let prev = crate::package::verify_with_key(old.package.as_bytes(), key)?;
            ensure!(
                prev.publisher == v.publisher && prev.service == v.service,
                "模块发布者或服务不匹配"
            );
            if old.digest == v.hash {
                return Ok(v.info());
            }
            ensure!(v.revision > prev.revision, "拒绝旧版本或同版本替换");
            grants = old
                .grants
                .iter()
                .filter(|p| v.permissions.contains(p))
                .cloned()
                .collect();
            if v.permissions.iter().any(|p| !prev.permissions.contains(p))
                && s.active.get(&v.service) == Some(&v.id)
            {
                ensure!(!automatic, "更新需要确认新增权限");
                s.active.remove(&v.service);
            }
        } else {
            ensure!(s.modules.len() < 8, "最多安装八个模块");
            let builtin_permission = match v.id.as_str() {
                "official.start-bitrate" => Some("video.geometry"),
                "official.packet-size" => Some("network.route-class"),
                _ => None,
            };
            if automatic
                && builtin_permission.is_some()
                && v.permissions
                    .iter()
                    .all(|p| Some(p.as_str()) == builtin_permission)
                && !s.chosen.contains(&v.service)
                && !s.active.contains_key(&v.service)
            {
                grants = v.permissions.clone();
                s.active.insert(v.service.clone(), v.id.clone());
            }
        }
        s.modules.insert(
            v.id.clone(),
            Installed {
                package,
                grants,
                digest: v.hash.clone(),
            },
        );
        Ok(v.info())
    })
}
pub fn activate(root: &Path, id: &str, hash: &str, grants: Vec<String>) -> Result<Value> {
    change(root, |s| {
        let item = s
            .modules
            .get_mut(id)
            .ok_or_else(|| anyhow::anyhow!("模块未安装"))?;
        let v = verify(item.package.as_bytes())?;
        ensure!(v.hash == hash, "模块内容已变化，请重新确认");
        ensure!(
            grants.len() <= v.permissions.len() && grants.iter().all(|p| v.permissions.contains(p)),
            "权限超出声明"
        );
        item.grants = grants;
        s.chosen.insert(v.service.clone());
        s.active.insert(v.service, id.to_owned());
        Ok(json!({"active":id}))
    })
}
pub fn deactivate(root: &Path, service: &str) -> Result<Value> {
    ensure!(SERVICES.contains(&service), "未知服务");
    change(root, |s| {
        s.chosen.insert(service.to_owned());
        s.active.remove(service);
        Ok(json!({"active":s.active}))
    })
}
pub fn remove(root: &Path, id: &str) -> Result<Value> {
    change(root, |s| {
        if BUILTINS.iter().any(|(key, _)| *key == id) {
            s.hidden.insert(id.into());
        }
        s.active.retain(|_, active| active != id);
        s.modules.remove(id);
        Ok(json!({"removed":id}))
    })
}
pub(crate) fn evaluate(
    root: &Path,
    service: &str,
    mut input: Budget,
    community_limit: u32,
) -> Result<Option<u32>> {
    let state = load(root)?;
    let Some(active) = state.active.get(service) else {
        return Ok(None);
    };
    let entry = state
        .modules
        .get(active)
        .ok_or_else(|| anyhow::anyhow!("启用的模块不可用"))?;
    // Compile once per signed payload, including across simultaneous session starts.
    static CACHE: OnceLock<Mutex<BTreeMap<String, (String, Arc<Verified>)>>> = OnceLock::new();
    let module = {
        let mut cache = CACHE
            .get_or_init(Default::default)
            .lock()
            .map_err(|_| anyhow::anyhow!("模块缓存不可用"))?;
        let key = crate::package::hex(
            ring::digest::digest(&ring::digest::SHA256, entry.package.as_bytes()).as_ref(),
        );
        if let Some((_, v)) = cache.get(service).filter(|(old, _)| old == &key) {
            v.clone()
        } else {
            let v = Arc::new(verify(entry.package.as_bytes())?);
            cache.insert(service.to_owned(), (key, v.clone()));
            v
        }
    };
    ensure!(
        active == &module.id && module.service == service && entry.digest == module.hash,
        "模块与索引不匹配"
    );
    let grants: Vec<_> = entry
        .grants
        .iter()
        .filter(|p| module.permissions.contains(p))
        .cloned()
        .collect();
    if !module.official {
        input.ceiling = input.ceiling.min(community_limit);
    }
    invoke(&module.module, service, input, &grants).map(Some)
}
