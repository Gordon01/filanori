//! ABI tests for the Unicode `wfx` exports through the in-memory fixture plugin.

mod common;

use std::fs;

use wfx::abi::{
    FS_COPYFLAGS_RESUME, FS_FILE_EXISTS, FS_FILE_NOTFOUND, FS_FILE_NOTSUPPORTED, FS_FILE_OK,
    MAX_PATH,
};
use wfx_host::{Found, OnExists, Plugin};

fn plugin() -> Plugin {
    let plugin = common::load("wfx-fixture");
    assert_eq!(plugin.init(0), 0, "FsInitW");
    plugin
}

#[test]
fn cli_lists_entries() {
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_wfx-host"))
        .arg(common::path("wfx-fixture"))
        .args(["ls", "/"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("hello.txt")
    );
}

#[test]
fn exports_only_unicode_and_unpaired_functions() {
    // SAFETY: the workspace fixture is trusted and exports the shared WFX ABI.
    let library = unsafe { libloading::Library::new(common::path("wfx-fixture")) }.unwrap();
    macro_rules! exported {
        ($name:ident) => {
            // SAFETY: each named export has its signature pinned by wfx::export!.
            assert!(
                unsafe { library.get::<wfx::abi::$name>(stringify!($name).as_bytes()) }.is_ok()
            );
        };
    }
    exported!(FsInitW);
    exported!(FsFindFirstW);
    exported!(FsFindNextW);
    exported!(FsGetFileW);
    exported!(FsFindClose);
    exported!(FsGetDefRootName);
    for name in ["FsInit", "FsFindFirst", "FsFindNext", "FsGetFile"] {
        // SAFETY: resolve only; no function pointer of this placeholder type is called.
        assert!(unsafe { library.get::<unsafe extern "C" fn()>(name.as_bytes()) }.is_err());
    }
}

#[test]
fn root_name_is_bounded() {
    let plugin = plugin();
    assert_eq!(plugin.root_name(MAX_PATH).as_deref(), Some("wfx-fixture"));
    assert_eq!(plugin.root_name(4).as_deref(), Some("wfx"));
    assert_eq!(plugin.root_name(1).as_deref(), Some(""));
}

#[test]
fn lists_root_entries() {
    let entries = plugin().list("/").unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names[..5],
        ["empty", "sub", "hello.txt", "big.bin", "ünï-😀.txt"]
    );
    assert!(entries[0].is_directory() && !entries[2].is_directory());
    assert_eq!(entries[2].size, 5);
    assert_eq!(entries[3].size, 5 << 30, "64-bit size split");
    assert_eq!(entries[5].name, "x".repeat(MAX_PATH - 1), "truncated + NUL");
}

#[test]
fn unicode_paths_round_trip() {
    let plugin = plugin();
    let entries = plugin.list("/ünï-😀").unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "ünï-😀.txt");
    let local = common::temp_dir("unicode-copy").join(&entries[0].name);
    let remote = format!("/ünï-😀/{}", entries[0].name);
    assert_eq!(plugin.copy_out(&remote, &local, OnExists::Fail), FS_FILE_OK);
    assert_eq!(fs::read(local).unwrap(), b"hello");
}

#[test]
fn accepts_1023_unit_input_path() {
    let path = format!("/{}", "x".repeat(1022));
    assert_eq!(path.encode_utf16().count(), 1023);
    let entries = plugin().list(&path).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].name, "long-path.txt");
}

#[test]
fn missing_and_empty_directories_fail() {
    let plugin = plugin();
    assert_eq!(plugin.list("/empty"), None);
    assert_eq!(plugin.list("/missing"), None);
    assert_eq!(plugin.close_invalid(), 0);
}

#[test]
fn next_after_exhaustion_stays_done() {
    let plugin = plugin();
    let Found { handle, .. } = plugin.find_first("/sub").unwrap();
    assert_eq!(plugin.find_next(&handle), None);
    assert_eq!(plugin.find_next(&handle), None);
    assert_eq!(plugin.find_close(handle), 0);
}

#[test]
fn nested_handles_are_independent() {
    let plugin = plugin();
    let root = plugin.find_first("/").unwrap();
    assert_eq!(root.entry.name, "empty");
    let sub = plugin.find_first("/sub/").unwrap();
    assert_eq!(sub.entry.name, "nested.txt");
    assert_eq!(plugin.find_next(&root.handle).unwrap().name, "sub");
    assert_eq!(plugin.find_next(&sub.handle), None);
    assert_eq!(plugin.find_close(sub.handle), 0);
    assert_eq!(plugin.find_next(&root.handle).unwrap().name, "hello.txt");
    assert_eq!(plugin.find_close(root.handle), 0);
}

#[test]
fn copies_out_with_overwrite_retry() {
    let plugin = plugin();
    let local = common::temp_dir("copy").join("hello.txt");
    let copy = |remote, on_exists| plugin.copy_out(remote, &local, on_exists);
    assert_eq!(copy("/hello.txt", OnExists::Fail), FS_FILE_OK);
    assert_eq!(fs::read(&local).unwrap(), b"hello");
    assert_eq!(copy("/hello.txt", OnExists::Fail), FS_FILE_EXISTS);
    assert_eq!(copy("/hello.txt", OnExists::Overwrite), FS_FILE_OK);
    assert_eq!(copy("/missing", OnExists::Overwrite), FS_FILE_NOTFOUND);
}

#[test]
#[ignore = "known gap: resume flag is ignored"]
fn resume_is_not_supported() {
    let plugin = plugin();
    let local = common::temp_dir("resume").join("hello.txt");
    fs::write(&local, b"he").unwrap();
    assert_eq!(
        plugin.get_file("/hello.txt", &local, FS_COPYFLAGS_RESUME),
        FS_FILE_NOTSUPPORTED
    );
}

#[test]
#[ignore = "known gap: zero timestamps instead of the ABI unknown-time sentinel"]
fn unknown_write_time_uses_sentinel() {
    let entries = plugin().list("/").unwrap();
    assert_eq!(entries[2].last_write, [0xffff_fffe, 0xffff_ffff]);
}
