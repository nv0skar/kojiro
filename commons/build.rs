//! Turns `prompts.json` into string constants (`prompts::EXTRACT`, …): a malformed file or a
//! prompt that isn't a string fails the build, not a request at runtime.

use std::{collections::BTreeMap, env, fs, path::Path};

fn main() {
    println!("cargo:rerun-if-changed=prompts.json");
    let raw = fs::read("prompts.json").expect("prompts.json");
    let prompts: BTreeMap<String, String> = serde_json::from_slice(&raw).expect("prompts.json: an object of strings");
    let code: String = prompts.iter().map(|(k, v)| format!("pub const {}: &str = {v:?};\n", k.to_uppercase())).collect();
    fs::write(Path::new(&env::var("OUT_DIR").unwrap()).join("prompts.rs"), code).unwrap();
}
