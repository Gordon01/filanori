//! Offline ABI tests for the real TotalDroid `fs_plugin`.

mod common;

use std::env;
use std::path::Path;
use std::sync::Once;

use wfx::abi::{FS_FILE_NOTFOUND, MAX_PATH};
use wfx_host::Plugin;

fn plugin() -> Plugin {
    static HOME: Once = Once::new();
    // The plugin logs under $HOME, which is unwritable in the Nix sandbox.
    // SAFETY: set once, before the plugin (or any other thread here) reads the environment.
    HOME.call_once(|| unsafe { env::set_var("HOME", common::temp_dir("home")) });
    let plugin = common::load("fs_plugin");
    assert_eq!(plugin.init(0), 0, "FsInitW");
    plugin
}

#[test]
fn root_name() {
    assert_eq!(plugin().root_name(MAX_PATH).as_deref(), Some("TotalDroid"));
}

#[test]
fn root_lists_demo_device() {
    let entries = plugin().list("/").unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "192.168.1.9");
    assert!(entries[0].is_directory());
}

#[test]
fn invalid_or_unreachable_paths_fail() {
    let plugin = plugin();
    assert_eq!(plugin.list("nope"), None);
    assert_eq!(plugin.list("/127.0.0.1:1"), None);
    assert_eq!(plugin.close_invalid(), 0);
}

#[test]
fn invalid_downloads_are_not_found() {
    let plugin = plugin();
    let local = Path::new(env!("CARGO_TARGET_TMPDIR")).join("unused");
    assert_eq!(plugin.get_file("/", &local, 0), FS_FILE_NOTFOUND);
    assert_eq!(
        plugin.get_file("/192.168.1.9/", &local, 0),
        FS_FILE_NOTFOUND
    );
}
