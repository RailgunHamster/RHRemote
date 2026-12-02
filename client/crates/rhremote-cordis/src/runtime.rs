//! Adapter from RHRemote's signed Wasm policy ABI to the upstream Cordis runtime.
use super::*;
use crate::registry::Installed;
use rh_cordis::{
    Binding, Context, DEFAULT_SWITCH_TIMEOUT, Manifest, Offer, Plugin, Runtime, State, Version,
    VersionReq,
};
use std::sync::{Arc, RwLock};

#[derive(Clone)]
struct Policy {
    module: Module,
    grants: Vec<String>,
    official: bool,
    // Match the signed envelope and consent before admitting a call from this store.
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

fn runtime(service: &str) -> Result<&'static RwLock<Runtime>> {
    static RATE: OnceLock<RwLock<Runtime>> = OnceLock::new();
    static PACKET: OnceLock<RwLock<Runtime>> = OnceLock::new();
    match service {
        SERVICE => Ok(RATE.get_or_init(Default::default)),
        PACKET_SERVICE => Ok(PACKET.get_or_init(Default::default)),
        _ => bail!("未知服务"),
    }
}

fn binding(runtime: &Runtime, service: &str) -> Binding {
    runtime.client().bind(service, VersionReq::STAR)
}

fn publish(
    runtime: &mut Runtime,
    previous: Option<&str>,
    id: &str,
    service: &str,
    revision: u64,
    policy: Policy,
) -> Result<()> {
    let mut manifest = Manifest::new(id, Version::new(1, 0, revision));
    manifest.provides.push(Offer {
        id: service.into(),
        version: Version::new(1, 0, 0),
        multi: false,
    });
    let plugin = Arc::new(PolicyPlugin { manifest, policy });
    if let Some(old) = previous {
        return runtime
            .switch_provider(old, plugin, DEFAULT_SWITCH_TIMEOUT)
            .map_err(anyhow::Error::msg);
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
    let runtime = runtime(service)?;
    let host = runtime
        .read()
        .map_err(|_| anyhow::anyhow!("模块运行时不可用"))?;
    let bound = binding(&host, slot);
    let missing = host.state(slot).is_none();
    drop(host);
    if missing {
        let mut host = runtime
            .write()
            .map_err(|_| anyhow::anyhow!("模块运行时不可用"))?;
        if host.state(slot).is_none() {
            let builtin = Policy {
                module: compile(bytes)?,
                grants: vec![permission.into()],
                official: true,
                source: None,
            };
            publish(&mut host, None, slot, slot, 0, builtin)?;
        }
    }
    call(&bound, service, input, input.ceiling)
}

fn call(bound: &Binding, service: &str, input: Budget, community_limit: u32) -> Result<u32> {
    bound
        .with(|policy: &Policy| {
            policy
                .call(service, input, community_limit)
                .map_err(|e| e.to_string())
        })
        .map_err(anyhow::Error::msg)
}

fn source(bound: &Binding) -> Result<Option<Arc<(String, Installed)>>> {
    Ok(bound
        .with_all(|policy: &Policy| Ok(policy.source.clone()))
        .map_err(anyhow::Error::msg)?
        .pop()
        .flatten())
}

fn plugin_id(service: &str, id: &str) -> String {
    // Prefix v1 package IDs (which can start with '.' or '-') and keep slots independent.
    format!("rhmod.{service}.{id}")
}

fn selected_policy(
    host: &mut Runtime,
    service: &str,
    selected: Option<(String, Installed)>,
) -> Result<Option<Binding>> {
    let binding = binding(host, service);
    let previous = source(&binding)?;
    if previous.as_deref() == selected.as_ref() {
        return Ok(previous.map(|_| binding));
    }
    let previous_id = previous.as_deref().map(|(id, _)| plugin_id(service, id));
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
        publish(
            host,
            previous_id.as_deref(),
            &next_id,
            service,
            module.revision,
            policy,
        )?;
        return Ok(Some(binding));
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
    let runtime = runtime(service)?;
    {
        let host = runtime
            .read()
            .map_err(|_| anyhow::anyhow!("模块运行时不可用"))?;
        let bound = binding(&host, service);
        let selected = registry::selection(root, service)?;
        if source(&bound)?.as_deref() == selected.as_ref() {
            return selected
                .map(|_| call(&bound, service, input, community_limit))
                .transpose();
        }
    }
    // Re-read the store after waiting for a writer. Hold the slot through admission
    // so concurrent clients using different stores cannot borrow each other's grants.
    let mut host = runtime
        .write()
        .map_err(|_| anyhow::anyhow!("模块运行时不可用"))?;
    let bound = selected_policy(&mut host, service, registry::selection(root, service)?)?;
    bound
        .map(|b| call(&b, service, input, community_limit))
        .transpose()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn released_store_loads_without_migration_and_bindings_follow_consent_changes() {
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
        assert_eq!(call(&original, SERVICE, budget, 1).unwrap(), 25);
        assert_eq!(
            call(
                &packet,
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
        assert_eq!(call(&restricted, SERVICE, budget, 1).unwrap(), 1);
        assert_eq!(call(&original, SERVICE, budget, 1).unwrap(), 1);
        deactivate(root, SERVICE).unwrap();
        assert!(resolve(SERVICE).unwrap().is_none());
        assert!(call(&restricted, SERVICE, budget, 1).is_err());
        assert!(resolve(PACKET_SERVICE).unwrap().is_some());
    }
}
