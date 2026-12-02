use base64::{Engine as _, engine::general_purpose::STANDARD};
use rhremote_cordis::{Budget, *};
use ring::{
    rand::SystemRandom,
    signature::{Ed25519KeyPair, KeyPair},
};
use serde_json::{Value, json};
use tempfile::tempdir;

fn key() -> Ed25519KeyPair {
    Ed25519KeyPair::from_pkcs8(
        Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .unwrap()
            .as_ref(),
    )
    .unwrap()
}
fn code(export: &str, body: &str) -> Vec<u8> {
    wat::parse_str(format!(
        "(module (func (export \"{export}\") (param i32 i32 i32 i32 i32) (result i32) {body}))"
    ))
    .unwrap()
}
fn sign(
    key: &Ed25519KeyPair,
    id: &str,
    service: &str,
    revision: u32,
    perms: &[&str],
    code: &[u8],
) -> Vec<u8> {
    let payload = serde_json::to_vec(
        &json!({"product":"RHRemote-Moonlight/cordis-module-v1","abi":1,"id":id,
        "revision":revision,"service":service,"permissions":perms,"wasm":STANDARD.encode(code)}),
    )
    .unwrap();
    serde_json::to_vec(&json!({"payload":STANDARD.encode(&payload),"publisher":STANDARD.encode(key.public_key().as_ref()),
        "signature":STANDARD.encode(key.sign(&payload).as_ref())})).unwrap()
}
#[test]
fn a_runtime_trap_falls_back_without_granting_geometry_or_affecting_another_reader() {
    let root = tempdir().unwrap();
    let signing = key();
    let id = "example.viewport";
    let program = code(
        BITRATE,
        "local.get 0 i32.const 1280 i32.eq if unreachable end i32.const 1",
    );
    let package = sign(&signing, id, SERVICE, 1, &["video.geometry"], &program);
    let digest = inspect(&package).unwrap()["digest"]
        .as_str()
        .unwrap()
        .to_owned();
    install(root.path(), &package, &digest, false).unwrap();
    activate(root.path(), id, &digest, vec![]).unwrap();
    assert_eq!(starting_rate(root.path(), budget()), 1);
    activate(root.path(), id, &digest, vec!["video.geometry".into()]).unwrap();
    assert_eq!(starting_rate(root.path(), budget()), 6);
    assert_eq!(
        starting_rate(
            root.path(),
            Budget {
                width: 1080,
                ..budget()
            }
        ),
        1
    );
}

#[test]
fn parallel_installs_preserve_both_entries_and_consent_includes_the_signer() {
    let root = tempdir().unwrap();
    let prog = code(BITRATE, "i32.const 2");
    let signer = key();
    let a = sign(&signer, "one", SERVICE, 1, &[], &prog);
    let other = sign(&key(), "one", SERVICE, 1, &[], &prog);
    assert_ne!(
        inspect(&a).unwrap()["digest"],
        inspect(&other).unwrap()["digest"]
    );
    let b = sign(&signer, "two", SERVICE, 1, &[], &prog);
    std::thread::scope(|scope| {
        for bytes in [&a, &b] {
            let p = root.path();
            scope.spawn(move || {
                let v = inspect(bytes).unwrap();
                install(p, bytes, v["digest"].as_str().unwrap(), false).unwrap();
            });
        }
    });
    assert_eq!(
        list(root.path()).unwrap()["modules"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

fn budget() -> Budget {
    Budget {
        width: 1280,
        height: 720,
        fps: 30,
        route: 3,
        ceiling: 6,
    }
}
const BITRATE: &str = "rh_start_bitrate_v1";
const PACKET: &str = "rh_packet_size_v1";

#[test]
fn simultaneous_stores_use_only_their_own_grants() {
    let signed = sign(
        &key(),
        "shared.route",
        SERVICE,
        1,
        &["network.route-class"],
        &code(
            BITRATE,
            "local.get 3 i32.const 0 i32.eq if (result i32) i32.const 1 else i32.const 2 end",
        ),
    );
    let digest = inspect(&signed).unwrap()["digest"]
        .as_str()
        .unwrap()
        .to_owned();
    let dirs = [tempdir().unwrap(), tempdir().unwrap()];
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for (index, dir) in dirs.iter().enumerate() {
            let root = dir.path();
            install(root, &signed, &digest, false).unwrap();
            let grants = if index == 0 {
                vec![]
            } else {
                vec!["network.route-class".into()]
            };
            activate(root, "shared.route", &digest, grants).unwrap();
            let start = &start;
            scope.spawn(move || {
                start.wait();
                for _ in 0..32 {
                    assert_eq!(starting_rate(root, budget()), index as u32 + 1);
                }
            });
        }
    });
}

#[test]
fn switching_between_installed_providers_retires_the_previous_binding() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let k = key();
    let add = |id, body| {
        let p = sign(&k, id, SERVICE, 1, &[], &code(BITRATE, body));
        let hash = inspect(&p).unwrap()["digest"].as_str().unwrap().to_owned();
        install(root, &p, &hash, false).unwrap();
        hash
    };
    // Both names were legal in v1, including the leading punctuation.
    let a = add(".first", "i32.const 1");
    let b = add("-second", "i32.const 2");
    for (id, hash, rate) in [(".first", &a, 1), ("-second", &b, 2), (".first", &a, 1)] {
        activate(root, id, hash, vec![]).unwrap();
        assert_eq!(starting_rate(root, budget()), rate);
    }
    remove(root, ".first").unwrap();
    assert_eq!(starting_rate(root, budget()), 6);
}

#[test]
fn new_connections_pick_up_revisions_and_use_only_granted_inputs() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let k = key();
    let id = "example.route";
    let perms = &["network.route-class"];
    let body = "local.get 3 i32.const 3 i32.eq if (result i32) i32.const 2 else local.get 4 end";
    let v1 = sign(&k, id, SERVICE, 1, perms, &code(BITRATE, body));
    let info = inspect(&v1).unwrap();
    let digest = info["digest"].as_str().unwrap();
    assert!(install(root, &v1, "other", false).is_err());
    assert!(install(root, &v1, digest, true).is_err());
    install(root, &v1, digest, false).unwrap();
    activate(root, id, digest, vec![]).unwrap();
    assert_eq!(starting_rate(root, budget()), 6);
    activate(root, id, digest, vec![perms[0].into()]).unwrap();
    let first = starting_rate(root, budget());
    assert_eq!(first, 2);
    let v2 = sign(
        &k,
        id,
        SERVICE,
        2,
        perms,
        &code(BITRATE, &body.replace("i32.const 2", "i32.const 1")),
    );
    let hash = inspect(&v2).unwrap()["digest"].as_str().unwrap().to_owned();
    assert!(apply_official(root, id, &v2).is_err());
    install(root, &v2, &hash, false).unwrap();
    assert_eq!(starting_rate(root, budget()), 1);
    assert_eq!(first, 2);
    assert!(activate(root, id, digest, vec![]).is_err());
    assert!(install(root, &v1, digest, false).is_err());
    let different = sign(&key(), id, SERVICE, 3, &[], &code(BITRATE, "local.get 4"));
    assert!(
        install(
            root,
            &different,
            inspect(&different).unwrap()["digest"].as_str().unwrap(),
            false
        )
        .is_err()
    );
    let extra = sign(
        &k,
        id,
        SERVICE,
        3,
        &["network.route-class", "video.geometry"],
        &code(BITRATE, "i32.const 1"),
    );
    let digest = inspect(&extra).unwrap()["digest"]
        .as_str()
        .unwrap()
        .to_owned();
    install(root, &extra, &digest, false).unwrap();
    assert_eq!(starting_rate(root, budget()), 6);
    assert!(activate(root, id, &digest, vec!["clipboard".into()]).is_err());
}
#[test]
fn two_independent_services_and_bounded_failure() {
    let tmp = tempdir().unwrap();
    let k = key();
    let root = tmp.path();
    for (id, service, export, body) in [
        ("example.rate", SERVICE, BITRATE, "i32.const 2"),
        ("example.packet", PACKET_SERVICE, PACKET, "i32.const 1200"),
    ] {
        let p = sign(&k, id, service, 1, &[], &code(export, body));
        let info = inspect(&p).unwrap();
        let h = info["digest"].as_str().unwrap();
        install(root, &p, h, false).unwrap();
        activate(root, id, h, vec![]).unwrap();
    }
    assert_eq!(starting_rate(root, budget()), 2);
    assert_eq!(
        packet_size(
            root,
            Budget {
                ceiling: 1392,
                ..budget()
            },
            0
        ),
        1200
    );
    assert_eq!(
        packet_size(
            root,
            Budget {
                ceiling: 1024,
                ..budget()
            },
            1024
        ),
        1024
    );
    deactivate(root, SERVICE).unwrap();
    assert_eq!(starting_rate(root, budget()), 6);
    assert_eq!(
        list(root).unwrap()["active"][PACKET_SERVICE],
        "example.packet"
    );
    remove(root, "example.packet").unwrap();
    assert_eq!(packet_size(root, budget(), 0), 0);
    let corrupt = root.join("modules-v1.json");
    std::fs::write(corrupt, b"{broken").unwrap();
    assert_eq!(starting_rate(root, budget()), 6);
}
#[test]
fn rejects_tampering_identity_impersonation_imports_and_nonterminating_work() {
    let k = key();
    let id = "community.demo";
    let sign_rate = |bytes: &[u8]| sign(&k, id, SERVICE, 1, &[], bytes);
    for bad in [code(BITRATE,"(loop br 0) i32.const 1"),code(BITRATE,"i32.const 500"),
        wat::parse_str("(module (import \"sys\" \"read\" (func)))").unwrap(),
        wat::parse_str("(module (memory 32) (func (export \"rh_start_bitrate_v1\") (param i32 i32 i32 i32 i32)(result i32)i32.const 1))").unwrap()] {
        assert!(inspect(&sign_rate(&bad)).is_err());
    }
    let good = code(BITRATE, "local.get 4");
    assert!(inspect(&sign(&k, "official.demo", SERVICE, 1, &[], &good)).is_err());
    let mut obj: Value = serde_json::from_slice(&sign_rate(&good)).unwrap();
    obj["payload"] = json!(STANDARD.encode("different"));
    assert!(inspect(&serde_json::to_vec(&obj).unwrap()).is_err());
    obj["publisher"] = json!("rhremote-release-rsa3072");
    assert!(inspect(&serde_json::to_vec(&obj).unwrap()).is_err());
}
#[test]
fn manager_requires_origin_and_secret_and_can_manage_a_signed_file() {
    let dir = tempdir().unwrap();
    let url = manager_url(dir.path()).unwrap();
    let (url, token) = url.split_once('#').unwrap();
    let origin = url.trim_end_matches('/');
    let agent = ureq::AgentBuilder::new().try_proxy_from_env(false).build();
    assert!(
        agent
            .get(url)
            .call()
            .unwrap()
            .into_string()
            .unwrap()
            .contains("模块管理")
    );
    let call = |origin: &str, token: &str, id: &str, args: Value| {
        agent
            .post(&format!("{url}action"))
            .set("Origin", origin)
            .set("Authorization", &format!("Bearer {token}"))
            .send_string(&json!({"id":id,"args":args}).to_string())
    };
    assert!(matches!(
        call("https://example.invalid", token, "modules.list", json!({})),
        Err(ureq::Error::Status(403, _))
    ));
    assert!(matches!(
        call(origin, "bad", "modules.list", json!({})),
        Err(ureq::Error::Status(403, _))
    ));
    let package = String::from_utf8(sign(
        &key(),
        "test.ui",
        SERVICE,
        1,
        &[],
        &code(BITRATE, "i32.const 1"),
    ))
    .unwrap();
    let v: Value = serde_json::from_str(
        &call(origin, token, "modules.inspect", json!({"package":package}))
            .unwrap()
            .into_string()
            .unwrap(),
    )
    .unwrap();
    let hash = &v["result"]["digest"];
    call(
        origin,
        token,
        "modules.install",
        json!({"package":package,"digest":hash}),
    )
    .unwrap();
    call(
        origin,
        token,
        "modules.activate",
        json!({"id":"test.ui","digest":hash,"grants":[]}),
    )
    .unwrap();
    assert_eq!(starting_rate(dir.path(), budget()), 1);
}
