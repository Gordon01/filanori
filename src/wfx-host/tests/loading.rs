//! Unicode export resolution and CLI loading using minimal shared libraries.

use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use wfx::abi::FS_FILE_NOTSUPPORTED;
use wfx_host::{LoadError, Plugin};

fn build(name: &str, configs: &[&str]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("loading")
        .join(name);
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{DLL_PREFIX}exports{DLL_SUFFIX}"));
    let mut command = Command::new("rustc");
    command
        .args(["--crate-type=cdylib", "--edition=2024"])
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/support/exports.rs"
        ))
        .arg("-o")
        .arg(&path);
    for config in configs {
        command.args(["--cfg", config]);
    }
    let output = command.output().expect("rustc runs");
    assert!(output.status.success(), "{output:?}");
    path
}

fn missing(path: &Path) {
    // SAFETY: the fixture exports the WFX ABI or omits the symbol entirely.
    assert!(matches!(
        unsafe { Plugin::load(path) },
        Err(LoadError::MissingExports)
    ));
}

#[test]
fn each_mandatory_export_is_required() {
    for config in [
        "missing_init",
        "missing_first",
        "missing_next",
        "missing_close",
    ] {
        let path = build(config, &["wide", config]);
        missing(&path);
    }
}

#[test]
fn optional_exports_are_not_required() {
    let path = build("optional", &["wide"]);
    // SAFETY: the fixture implements the mandatory WFX signatures.
    let plugin = unsafe { Plugin::load(&path) }.unwrap();
    assert_eq!(plugin.init(0), 16);
    assert_eq!(plugin.root_name(20), None);
    assert_eq!(
        plugin.get_file("/remote", Path::new("local"), 0),
        FS_FILE_NOTSUPPORTED
    );
    assert_eq!(plugin.list("/"), None);
    assert_eq!(plugin.close_invalid(), 0);
}

fn cli_init(path: &Path) {
    let output = Command::new(env!("CARGO_BIN_EXE_wfx-host"))
        .arg(path)
        .args(["ls", "/"])
        .output()
        .unwrap();
    // The fixture deliberately returns INVALID_HANDLE_VALUE from find-first.
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("init: 16\n"), "{stderr}");
    assert!(stderr.contains("FsFindFirstW failed"), "{stderr}");
}

#[test]
fn cli_uses_unicode_exports() {
    let path = build("both", &["wide"]);
    cli_init(&path);
}

#[test]
fn cli_rejects_removed_ansi_flag() {
    let output = Command::new(env!("CARGO_BIN_EXE_wfx-host"))
        .args(["unused-plugin", "--ansi", "ls", "/"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("unexpected argument '--ansi'"), "{stderr}");
    assert!(!stderr.contains("init:"), "{stderr}");
}

#[test]
fn ansi_exports_cannot_replace_missing_unicode_exports() {
    for (name, configs) in [("ansi", vec![]), ("partial", vec!["wide", "partial_wide"])] {
        let path = build(name, &configs);
        missing(&path);
        let output = Command::new(env!("CARGO_BIN_EXE_wfx-host"))
            .arg(&path)
            .args(["ls", "/"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("MissingExports"), "{stderr}");
        assert!(!stderr.contains("init:"), "{stderr}");
    }
}

#[test]
fn library_load_errors_remain_errors() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("nonexistent-plugin");
    // SAFETY: the path does not name a library, so no plugin code is executed.
    assert!(matches!(
        unsafe { Plugin::load(&path) },
        Err(LoadError::Library(_))
    ));
    let output = Command::new(env!("CARGO_BIN_EXE_wfx-host"))
        .arg(&path)
        .args(["ls", "/"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("Library("), "{stderr}");
    assert!(!stderr.contains("init:"), "{stderr}");
}
