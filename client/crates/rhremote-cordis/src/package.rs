use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{digest, signature};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const MAX_PACKAGE: usize = 128 * 1024;
const PRODUCT: &str = "RHRemote-Moonlight/cordis-module-v1";
pub(crate) const OFFICIAL_KEY: &[u8] =
    include_bytes!("../../../../server/update-keys/release-rsa3072-20261109.der");

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Envelope {
    pub payload: String,
    pub publisher: String,
    pub signature: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    product: String,
    abi: u32,
    id: String,
    revision: u64,
    service: String,
    permissions: Vec<String>,
    wasm: String,
}
pub(crate) struct Verified {
    pub id: String,
    pub revision: u64,
    pub permissions: Vec<String>,
    pub official: bool,
    pub publisher: String,
    pub hash: String,
    pub module: Module,
    pub service: String,
}
impl Verified {
    pub fn info(&self) -> Value {
        json!({"id":self.id,"revision":self.revision,"permissions":self.permissions,
        "publisher":self.publisher,"official":self.official,"digest":self.hash,"service":self.service})
    }
}
pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
pub(crate) fn verify(bytes: &[u8]) -> Result<Verified> {
    verify_with_key(bytes, OFFICIAL_KEY)
}
pub(crate) fn verify_with_key(bytes: &[u8], official_key: &[u8]) -> Result<Verified> {
    ensure!(bytes.len() <= MAX_PACKAGE, "模块包过大");
    let env: Envelope = serde_json::from_slice(bytes)?;
    let payload = STANDARD.decode(&env.payload)?;
    let sig = STANDARD.decode(&env.signature)?;
    let official = env.publisher == "rhremote-release-rsa3072";
    let publisher = if official {
        signature::UnparsedPublicKey::new(&signature::RSA_PKCS1_2048_8192_SHA256, official_key)
            .verify(&payload, &sig)
            .map_err(|_| anyhow::anyhow!("官方模块签名无效"))?;
        env.publisher
    } else {
        let key = STANDARD.decode(env.publisher)?;
        signature::UnparsedPublicKey::new(&signature::ED25519, &key)
            .verify(&payload, &sig)
            .map_err(|_| anyhow::anyhow!("第三方模块签名无效"))?;
        hex(digest::digest(&digest::SHA256, &key).as_ref())
    };
    let m: Manifest = serde_json::from_slice(&payload)?;
    ensure!(
        m.product == PRODUCT && m.abi == 1 && SERVICES.contains(&m.service.as_str()),
        "不支持的模块产品或 ABI"
    );
    ensure!(
        (1..=64).contains(&m.id.len())
            && m.id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.'),
        "无效模块标识"
    );
    ensure!(
        official == m.id.starts_with("official.") && m.revision > 0,
        "模块命名空间或版本无效"
    );
    ensure!(
        m.permissions.len() <= 2
            && m.permissions
                .iter()
                .all(|p| matches!(p.as_str(), "video.geometry" | "network.route-class"))
            && m.permissions.iter().collect::<BTreeSet<_>>().len() == m.permissions.len(),
        "模块请求了未知或重复权限"
    );
    let code = STANDARD.decode(m.wasm)?;
    ensure!(code.len() <= 64 * 1024, "模块字节码过大");
    let module = compile(&code)?;
    let ceiling = if m.service == PACKET_SERVICE {
        1392
    } else {
        25
    };
    invoke(
        &module,
        &m.service,
        Budget {
            width: 1920,
            height: 1080,
            fps: 30,
            route: 1,
            ceiling,
        },
        &m.permissions,
    )?;
    // Consent is bound to both publisher and payload, including after uninstall/reinstall.
    let mut identity = digest::Context::new(&digest::SHA256);
    identity.update(publisher.as_bytes());
    identity.update(&[0]);
    identity.update(&payload);
    Ok(Verified {
        id: m.id,
        revision: m.revision,
        permissions: m.permissions,
        official,
        publisher,
        hash: hex(identity.finish().as_ref()),
        module,
        service: m.service,
    })
}
pub fn inspect(bytes: &[u8]) -> Result<Value> {
    Ok(verify(bytes)?.info())
}
