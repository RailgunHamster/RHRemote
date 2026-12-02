use std::{env, fs, path::PathBuf};
fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    for id in ["official.start-bitrate", "official.packet-size"] {
        let path = format!("../../modules/{id}.wat");
        println!("cargo:rerun-if-changed={path}");
        let bytes = wat::parse_file(path).expect("invalid built-in RHRemote module");
        fs::write(out.join(format!("{id}.wasm")), bytes).unwrap();
    }
}
