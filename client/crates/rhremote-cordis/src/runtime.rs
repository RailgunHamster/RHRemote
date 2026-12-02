//! Adapter from RHRemote's signed Wasm policy ABI to the upstream Cordis runtime.
use super::*;
use crate::registry::Installed;
use rh_cordis::{
    Binding, Context, Lease, Manifest, Offer, Plugin, Runtime, State, Version, VersionReq,
};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone)]
struct Policy {
    module: Module,
    grants: Vec<String>,
    official: bool,
    // Match the entire signed envelope and the current consent before reusing a lease.
    source: Option<Arc<(String, Installed)>>,
}

impl Policy {
    fn call(&self, service: &str, mut input: Budget, community_limit: u32) -> Result<u32> {
        if !self.official {
            input.ceiling = input.ceiling.min(community_limit);
        }
        invoke(&self.module, service, input, &self.grants)
    }
}

struct PolicyPlugin {
    manifest: Manifest,
    policy: Policy,
}

impl Plugin for PolicyPlugin {
    fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    fn activate(&self, ctx: &mut Context<'_>) -> rh_cordis::Result<()> {
        ctx.provide(&self.manifest.provides[0].id, self.policy.clone())
    }
}

fn runtime() -> Result<MutexGuard<'static, Runtime>> {
    static HOST: OnceLock<Mutex<Runtime>> = OnceLock::new();
    HOST.get_or_init(Default::default)
        .lock()
        .map_err(|_| anyhow::anyhow!("模块运行时不可用"))
}

fn binding(runtime: &Runtime, service: &str) -> Binding {
    runtime.client().bind(service, VersionReq::STAR)
}

fn publish(
    runtime: &mut Runtime,
    id: &str,
    service: &str,
    revision: u64,
    policy: Policy,
) -> Result<()> {
    let mut manifest = Manifest::new(id, Version::new(1, 0, revision));
    manifest.provides.push(Offer {
        id: service.into(),
        version: Version::new(1, 0, 0),
        // A provider switch stages its successor before retiring the previous generation.
        multi: true,
    });
    let plugin = Arc::new(PolicyPlugin { manifest, policy });
    if runtime.state(id).is_some() {
        return runtime.replace(plugin).map_err(anyhow::Error::msg);
    }
    let state = runtime.mount(plugin).map_err(anyhow::Error::msg)?;
    if state != State::Active {
        runtime.unmount(id).map_err(anyhow::Error::msg)?;
        bail!("模块未能启动: {state:?}");
    }
    Ok(())
}

pub(super) fn embedded(service: &str, input: Budget) -> Result<u32> {
    let (slot, bytes, permission): (_, &[u8], _) = match service {
        SERVICE => (
            "builtin.stream.start-bitrate.v1",
            include_bytes!(concat!(env!("OUT_DIR"), "/official.start-bitrate.wasm")),
            "video.geometry",
        ),
        PACKET_SERVICE => (
            "builtin.stream.packet-size.v1",
            include_bytes!(concat!(env!("OUT_DIR"), "/official.packet-size.wasm")),
            "network.route-class",
        ),
        _ => bail!("未知内置服务"),
    };
    let policy = {
        let mut host = runtime()?;
        let binding = binding(&host, slot);
        if host.state(slot).is_none() {
            let builtin = Policy {
                module: compile(bytes)?,
                grants: vec![permission.into()],
                official: true,
                source: None,
            };
            publish(&mut host, slot, slot, 0, builtin)?;
        }
        binding.get::<Policy>().map_err(anyhow::Error::msg)?
    };
    policy.call(service, input, input.ceiling)
}

fn plugin_id(service: &str, id: &str) -> String {
    // Prefix v1 package IDs (which can start with '.' or '-') and keep slots independent.
    format!("rhmod.{service}.{id}")
}

fn selected_policy(
    host: &mut Runtime,
    service: &str,
    selected: Option<(String, Installed)>,
) -> Result<Option<Lease<Policy>>> {
    let binding = binding(host, service);
    let previous = binding.get::<Policy>().ok();
    let previous_source = previous
        .as_ref()
        .and_then(|policy| policy.source.as_deref());
    if previous_source == selected.as_ref() {
        return Ok(previous);
    }
    let previous_id = previous_source.map(|(id, _)| plugin_id(service, id));
    if let Some((id, entry)) = selected {
        let module = package::verify(entry.package.as_bytes())?;
        ensure!(
            module.id == id && module.service == service && module.hash == entry.digest,
            "模块与索引不匹配"
        );
        let grants = entry
            .grants
            .iter()
            .filter(|p| module.permissions.contains(p))
            .cloned()
            .collect();
        let next_id = plugin_id(service, &id);
        let policy = Policy {
            module: module.module,
            grants,
            official: module.official,
            source: Some(Arc::new((id, entry))),
        };
        publish(host, &next_id, service, module.revision, policy)?;
        if let Some(old) = previous_id.filter(|old| old != &next_id) {
            host.unmount(&old).map_err(anyhow::Error::msg)?;
        }
        return binding.get().map(Some).map_err(anyhow::Error::msg);
    }
    if let Some(old) = previous_id {
        host.unmount(&old).map_err(anyhow::Error::msg)?;
    }
    Ok(None)
}

pub(super) fn evaluate(
    root: &Path,
    service: &str,
    input: Budget,
    community_limit: u32,
) -> Result<Option<u32>> {
    let selected = registry::selection(root, service)?;
    let policy = selected_policy(&mut *runtime()?, service, selected)?;
    // Run Wasm after releasing the topology lock. Its Cordis lease pins this generation.
    policy
        .map(|p| p.call(service, input, community_limit))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn released_store_loads_without_migration_and_leases_retain_their_grants() {
        // Written by v0.2.34 after applying both signed cordis-v1 release assets.
        let snapshot = include_bytes!("../tests/fixtures/store-0.2.34.json");
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("modules-v1.json");
        std::fs::write(&path, snapshot).unwrap();
        let root = dir.path();
        let budget = Budget {
            width: 1920,
            height: 1080,
            fps: 30,
            route: 3,
            ceiling: 25,
        };
        let mut host = Runtime::default();
        let mut resolve =
            |service| selected_policy(&mut host, service, registry::selection(root, service)?);
        let original = resolve(SERVICE).unwrap().unwrap();
        let packet = resolve(PACKET_SERVICE).unwrap().unwrap();
        assert_eq!(original.call(SERVICE, budget, 1).unwrap(), 25);
        assert_eq!(
            packet
                .call(
                    PACKET_SERVICE,
                    Budget {
                        ceiling: 1392,
                        ..budget
                    },
                    1200
                )
                .unwrap(),
            1024
        );
        assert_eq!(std::fs::read(&path).unwrap(), snapshot);

        let (id, entry) = registry::selection(root, SERVICE).unwrap().unwrap();
        activate(root, &id, &entry.digest, vec![]).unwrap();
        let restricted = resolve(SERVICE).unwrap().unwrap();
        assert_eq!(restricted.call(SERVICE, budget, 1).unwrap(), 1);
        assert_eq!(original.call(SERVICE, budget, 1).unwrap(), 25);
        deactivate(root, SERVICE).unwrap();
        assert!(resolve(SERVICE).unwrap().is_none());
        assert_eq!(restricted.call(SERVICE, budget, 1).unwrap(), 1);
        assert!(resolve(PACKET_SERVICE).unwrap().is_some());
    }
}
