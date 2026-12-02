use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};

#[test]
fn mirror_packages_follow_signer_revision_consent_and_removal() {
    // Signed by a throwaway fixture key; production only trusts OFFICIAL_KEY.
    let data: Value =
        serde_json::from_str(include_str!("../tests/fixtures/official.json")).unwrap();
    let key = STANDARD.decode(data["public"].as_str().unwrap()).unwrap();
    let package = |i: usize| serde_json::to_vec(&data["packages"][i]).unwrap();
    let id = "official.start-bitrate";
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    assert!(apply_official(root, id, &package(0)).is_err());
    assert!(apply_with_key(root, "official.packet-size", &package(0), &key).is_err());
    apply_with_key(root, id, &package(0), &key).unwrap();
    let s = load(root).unwrap();
    assert_eq!(s.active[SERVICE], id);
    assert_eq!(s.modules[id].grants, ["video.geometry"]);
    apply_with_key(root, id, &package(1), &key).unwrap();
    let snapshot = std::fs::read(root.join("modules-v1.json")).unwrap();
    assert!(apply_with_key(root, id, &package(0), &key).is_err());
    assert!(apply_with_key(root, id, &package(2), &key).is_err());
    assert_eq!(
        std::fs::read(root.join("modules-v1.json")).unwrap(),
        snapshot
    );
    deactivate(root, SERVICE).unwrap();
    apply_with_key(root, id, &package(2), &key).unwrap();
    assert!(!load(root).unwrap().active.contains_key(SERVICE));
    remove(root, id).unwrap();
    assert!(!official_targets(root).unwrap().iter().any(|v| v == id));
    assert!(apply_with_key(root, id, &package(2), &key).is_err());
}
