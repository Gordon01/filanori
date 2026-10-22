//! Builds a workspace plugin for an integration test binary.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;

use serde_json::Value;
use wfx_host::Plugin;

/// Builds `package` once per test binary (one package per binary) and loads its cdylib.
///
pub fn load(package: &str) -> Plugin {
    // SAFETY: workspace plugins are built here and export the ABI signatures.
    unsafe { Plugin::load(path(package)) }.expect("plugin loads")
}

/// Builds the plugin once and returns its library path.
pub fn path(package: &str) -> &'static PathBuf {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| build(package))
}

/// Runs `cargo build -p <package>` into a test-only target dir and returns the cdylib path.
fn build(package: &str) -> PathBuf {
    let output = Command::new(env!("CARGO"))
        .args(["build", "--message-format=json", "-p", package])
        .arg("--target-dir")
        .arg(concat!(env!("CARGO_TARGET_TMPDIR"), "/plugins"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .expect("cargo runs");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .expect("cargo emits UTF-8 JSON")
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| message["target"]["kind"][0] == "cdylib")
        .flat_map(|message| message["filenames"].as_array().cloned().unwrap_or_default())
        .find_map(|file| file.as_str().map(PathBuf::from))
        .unwrap_or_else(|| panic!("no cdylib built for {package}"))
}

/// A fresh empty directory under the test target dir.
pub fn temp_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("temp dir is creatable");
    dir
}
