//! Unicode export resolution, capabilities, and CLI loading using minimal shared libraries.

mod common;

use std::env;
use std::env::consts::{DLL_PREFIX, DLL_SUFFIX};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Arc;

use wfx_host::{Config, FileSource, Host, LoadError, Unattended};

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

fn build_browse_example() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("loading")
        .join("browse-example");
    fs::create_dir_all(&dir).unwrap();
    let target_dir = dir.join("target");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../wfx/Cargo.toml");
    let output = Command::new("cargo")
        .args([
            "build",
            "--locked",
            "--offline",
            "--message-format=json",
            "--manifest-path",
        ])
        .arg(manifest)
        .args(["--example", "browse-only", "--target-dir"])
        .arg(&target_dir)
        .output()
        .expect("cargo builds the example plugin");
    assert!(output.status.success(), "{output:?}");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|message| {
            message["reason"] == "compiler-artifact" && message["target"]["name"] == "browse-only"
        })
        .and_then(|message| message["filenames"].as_array().cloned())
        .and_then(|files| {
            files.into_iter().find_map(|file| {
                let path = PathBuf::from(file.as_str()?);
                (path
                    .extension()
                    .is_some_and(|ext| ext == DLL_SUFFIX.trim_start_matches('.')))
                .then_some(path)
            })
        })
        .expect("Cargo emits the example cdylib path")
}

fn open(path: &Path) -> Result<FileSource, LoadError> {
    let config = Config {
        ini_path: "wfx.ini".into(),
        ..Config::default()
    };
    let host = Host::new(config, Arc::new(Unattended));
    // SAFETY: the test library exports the WFX ABI or omits symbols entirely.
    unsafe { host.open(path) }
}

fn cli(path: &Path) -> (Output, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_wfx-host"))
        .arg(path)
        .args(["ls", "/"])
        .output()
        .unwrap();
    let stderr = String::from_utf8(output.stderr.clone()).unwrap();
    (output, stderr)
}

#[test]
fn each_mandatory_export_is_required() {
    for (config, name) in [
        ("missing_init", "FsInitW"),
        ("missing_first", "FsFindFirstW"),
        ("missing_next", "FsFindNextW"),
        ("missing_close", "FsFindClose"),
    ] {
        let path = build(config, &["wide", config]);
        assert!(
            matches!(open(&path), Err(LoadError::MissingExport(missing)) if missing == name),
            "{config}"
        );
    }
}

#[test]
fn ansi_exports_cannot_replace_missing_unicode_exports() {
    for (name, configs) in [("ansi", vec![]), ("partial", vec!["wide", "partial_wide"])] {
        let path = build(name, &configs);
        assert!(
            matches!(open(&path), Err(LoadError::MissingExport(_))),
            "{name}"
        );
        let (output, stderr) = cli(&path);
        assert!(!output.status.success());
        assert!(stderr.contains("missing mandatory WFX export"), "{stderr}");
    }
}

#[test]
fn capabilities_follow_optional_exports() {
    let source = open(&build("optional", &["wide"])).unwrap();
    let caps = source.capabilities();
    assert!(caps.list && caps.calc_statistics);
    assert!(!caps.copy_out && !caps.copy_in && !caps.delete && !caps.set_file_property);
    assert!(!source.properties().custom_icon);
    // The invalid handle lists as just the synthesized parent.
    let names: Vec<String> = source
        .list("/")
        .unwrap()
        .into_iter()
        .map(|f| f.name)
        .collect();
    assert_eq!(names, [".."]);

    let source = open(&build("get", &["wide", "get"])).unwrap();
    let caps = source.capabilities();
    assert!(caps.copy_out && !caps.copy_in && !caps.copy && !caps.move_);

    let source = open(&build("put", &["wide", "put"])).unwrap();
    let caps = source.capabilities();
    assert!(caps.copy_in && !caps.copy_out && !caps.copy && !caps.move_);
}

#[test]
fn browse_only_example_loads_and_exposes_only_browsing() {
    let source = open(&build_browse_example()).unwrap();
    let caps = source.capabilities();
    assert!(caps.list && caps.calc_statistics);
    assert!(!caps.copy_out && !caps.copy_in && !caps.copy && !caps.move_);

    let names: Vec<_> = source
        .list("/")
        .unwrap()
        .into_iter()
        .map(|file| file.name)
        .collect();
    assert!(names.iter().any(|name| name == "hello.txt"));
}

#[test]
fn finalize_export_delegates_to_plugin() {
    const CHILD: &str = "WFX_HOST_TEST_FINALIZE_CHILD";
    const PLUGIN: &str = "WFX_HOST_TEST_FINALIZE_PLUGIN";
    if env::var_os(CHILD).is_some() {
        let path = env::var_os(PLUGIN).expect("plugin path is supplied by the parent");
        // SAFETY: the library is the workspace plugin with the expected WFX ABI.
        let library = unsafe { libloading::Library::new(path) }.expect("plugin loads");
        // SAFETY: these are the plugin's WFX and Double Commander export signatures.
        let (initialize, finalize) = unsafe {
            let initialize = *library
                .get::<wfx::abi::FsInitW>(b"FsInitW")
                .expect("initialization export");
            let finalize = *library
                .get::<extern "C" fn()>(b"ExtensionFinalize")
                .expect("finalization export");
            assert!(
                library
                    .get::<wfx::abi::FsStatusInfoW>(b"FsStatusInfoW")
                    .is_ok()
            );
            (initialize, finalize)
        };
        // Keep the plugin loaded like wfx-host; logging may outlive finalization.
        std::mem::forget(library);
        // SAFETY: the callback pointers are optional.
        assert_eq!(unsafe { initialize(0, None, None, None) }, 0);
        finalize();
        // SAFETY: the callback pointers are optional.
        assert_eq!(unsafe { initialize(0, None, None, None) }, 1);
        println!("finalization hook verified");
        return;
    }

    let home = common::temp_dir(&format!("finalize-home-{}", std::process::id()));
    let output = Command::new(env::current_exe().expect("test executable path"))
        .args([
            "--exact",
            "finalize_export_delegates_to_plugin",
            "--nocapture",
        ])
        .env("HOME", &home)
        .env(CHILD, "1")
        .env(PLUGIN, common::path("filanori"))
        .output()
        .expect("finalizer test process runs");
    fs::remove_dir_all(&home).expect("remove finalizer test home");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(stdout.contains("finalization hook verified"), "{stdout}");
}

#[test]
fn cli_lists_through_unicode_exports() {
    let (output, stderr) = cli(&build("both", &["wide"]));
    assert!(output.status.success(), "{stderr}");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        "d            0 .."
    );
}

#[test]
fn library_load_errors_remain_errors() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("nonexistent-plugin");
    assert!(matches!(open(&path), Err(LoadError::Library(_))));
    let (output, stderr) = cli(&path);
    assert!(!output.status.success());
    assert!(stderr.contains("cannot open plugin library"), "{stderr}");
}
