//! Offline package tool. Outputs use create_new so a signing key or package is never overwritten.
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::json;
use std::{
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};
fn write_new(path: &str, bytes: &[u8], private: bool) -> Result<()> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(if private { 0o600 } else { 0o644 });
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut f = options.open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [op, out] if op == "keygen" => {
            let k = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
                .map_err(|_| anyhow::anyhow!("key generation failed"))?;
            write_new(out, k.as_ref(), true)
        }
        [op, id, rev, service, input, out, perms @ ..] if op == "manifest" => {
            ensure!(
                rhremote_cordis::SERVICES.contains(&service.as_str()),
                "unknown service"
            );
            let revision = rev.parse::<u64>()?;
            ensure!(revision > 0, "positive revision required");
            let code =
                wat::parse_file(Path::new(input)).context("expected a .wat or .wasm module")?;
            ensure!(code.len() <= 65536, "module exceeds 64 KiB");
            let payload = json!({"product":"RHRemote-Moonlight/cordis-module-v1","abi":1,"id":id,"revision":revision,
                "service":service,"permissions":perms,"wasm":STANDARD.encode(code)});
            write_new(out, &serde_json::to_vec(&payload)?, false)
        }
        [op, manifest, key_or_sig, out] if op == "sign-community" || op == "seal-official" => {
            let bytes = fs::read(manifest)?;
            let (publisher, signature) = if op == "sign-community" {
                let secret = fs::read(key_or_sig)?;
                let key = Ed25519KeyPair::from_pkcs8(&secret)
                    .map_err(|_| anyhow::anyhow!("expected an Ed25519 PKCS#8 key"))?;
                (
                    STANDARD.encode(key.public_key().as_ref()),
                    STANDARD.encode(key.sign(&bytes).as_ref()),
                )
            } else {
                (
                    "rhremote-release-rsa3072".into(),
                    STANDARD.encode(fs::read(key_or_sig)?),
                )
            };
            let package = serde_json::to_vec(
                &json!({"payload":STANDARD.encode(bytes),"publisher":publisher,"signature":signature}),
            )?;
            let info = rhremote_cordis::inspect(&package)?;
            write_new(out, &package, false)?;
            println!("{}", serde_json::to_string_pretty(&info)?);
            Ok(())
        }
        [op, file] if op == "inspect" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&rhremote_cordis::inspect(&fs::read(file)?)?)?
            );
            Ok(())
        }
        _ => bail!(
            "rhmod keygen PRIVATE.pk8 | manifest ID REV SERVICE INPUT.wat OUTPUT.json [PERMISSION ...] | sign-community MANIFEST PRIVATE.pk8 OUTPUT.rhmod | seal-official MANIFEST SIGNATURE OUTPUT.rhmod | inspect PACKAGE.rhmod"
        ),
    }
}
