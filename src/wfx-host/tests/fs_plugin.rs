//! Offline tests for the real TotalDroid `fs_plugin` through the DC host.

mod common;

use std::env;
use std::path::Path;
use std::sync::{Arc, Once};

use wfx::abi::FS_FILE_NOTFOUND;
use wfx_host::{Config, File, FileSource, Host, Unattended};

fn open() -> FileSource {
    static HOME: Once = Once::new();
    // The plugin logs under $HOME, which is unwritable in the Nix sandbox.
    // SAFETY: set once, before the plugin (or any other thread here) reads the environment.
    HOME.call_once(|| unsafe { env::set_var("HOME", common::temp_dir("home")) });
    let config = Config {
        ini_path: common::temp_dir("ini").join("wfx.ini"),
        ..Config::default()
    };
    let host = Host::new(config, Arc::new(Unattended));
    // SAFETY: the workspace plugin implements the WFX ABI.
    unsafe { host.open(common::path("fs_plugin")) }.expect("plugin loads")
}

#[test]
fn root_name() {
    assert_eq!(open().root(), "TotalDroid");
}

#[test]
fn root_lists_discovered_devices_without_a_hardcoded_entry() {
    let source = open();
    let files = source.list("/").unwrap();
    assert_eq!(files.first().map(|file| file.name.as_str()), Some(".."));
    assert!(files.iter().skip(1).all(File::is_directory));
    let capabilities = source.capabilities();
    assert!(!capabilities.copy_in);
    assert!(!capabilities.copy);
    assert!(!capabilities.move_);
    assert!(!capabilities.delete);
    assert!(!capabilities.create_directory);
}

#[test]
fn invalid_or_unreachable_paths_fail() {
    let source = open();
    assert!(source.module().find_first("nope").is_none());
    assert!(source.module().find_first("/127.0.0.1:1").is_none());
    assert!(!source.exists("/127.0.0.1:1", true, false));
}

#[test]
fn invalid_downloads_are_not_found() {
    let source = open();
    let local = Path::new(env!("CARGO_TARGET_TMPDIR")).join("unused");
    let local = local.to_str().unwrap();
    let mut info = File::regular("/", "x", 0).remote_info();
    assert_eq!(
        source.module().get_file("/", local, 0, &mut info),
        FS_FILE_NOTFOUND
    );
    assert_eq!(
        source
            .module()
            .get_file("/192.168.1.9/", local, 0, &mut info),
        FS_FILE_NOTFOUND
    );
}
