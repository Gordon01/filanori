mod common;

use std::{
    io::Cursor,
    ops::ControlFlow,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use common::Server;
use wft::{Download, EntryKind, Error, Overwrite, Wft};

async fn connect() -> (Server, Wft) {
    let server = Server::start().await;
    let wft = Wft::new(server.address).await.unwrap();
    (server, wft)
}

async fn read_all(mut download: Download) -> Vec<u8> {
    let mut content = Vec::new();
    while let Some(chunk) = download.chunk().await.unwrap() {
        content.extend_from_slice(&chunk);
    }
    content
}

fn continue_upload(_: u64) -> ControlFlow<()> {
    ControlFlow::Continue(())
}

#[tokio::test]
async fn info_endpoints_decode() {
    let (_server, wft) = connect().await;

    let info = wft.app_info().await.unwrap();
    assert_eq!((info.version.as_str(), info.is_pro), ("4.1.2", false));
    assert!(!wft.login_enabled().await.unwrap());
    assert_eq!(wft.wifi_status().await.unwrap().link_speed_mbps, 780);
    assert_eq!(
        wft.trash_paths().await.unwrap().root,
        "/storage/emulated/0/.FileTransfer/.Trash",
    );
    let flags = wft.storage_flags().await.unwrap();
    assert!(!flags.has_sd_card && flags.has_mounted_storage);
    assert_eq!(wft.speed_test().await.unwrap().bytes, 1024);
}

#[tokio::test]
async fn mkdir_uses_the_single_segment_form_and_maps_statuses() {
    let (server, wft) = connect().await;

    wft.mkdir("scratch").await.unwrap();
    assert!(server.has_dir("scratch"));
    assert_eq!(
        server.requests(),
        ["PATCH /%2Fstorage%2Femulated%2F0%2Fscratch/"],
    );

    assert!(
        matches!(wft.mkdir("scratch").await, Err(Error::AlreadyExists(path)) if path == "scratch")
    );
    assert!(matches!(
        wft.mkdir("missing/child").await,
        Err(Error::NotFound(_))
    ));
    for invalid in ["", "/", "scratch/../x"] {
        assert!(
            matches!(wft.mkdir(invalid).await, Err(Error::InvalidPath(_))),
            "{invalid:?}"
        );
    }
    assert_eq!(
        server.requests().len(),
        3,
        "invalid paths must not reach the server"
    );
}

#[tokio::test]
async fn trash_refuses_the_storage_root_before_sending() {
    let (server, wft) = connect().await;
    server.add_file("a.txt", b"a");
    server.add_file("dir/b.txt", b"b");

    assert!(matches!(
        wft.trash(["a.txt", "/"]).await,
        Err(Error::InvalidPath(_))
    ));
    assert!(server.requests().is_empty());

    wft.trash(["a.txt", "dir", "missing"]).await.unwrap();
    assert_eq!(server.trashed(), ["a.txt", "dir"]);
    assert!(server.file_names().is_empty());

    wft.empty_trash().await.unwrap();
    assert_eq!(server.state().empty_trash_calls, 1);
}

#[tokio::test]
async fn stat_distinguishes_files_folders_and_missing_paths() {
    let (server, wft) = connect().await;
    server.add_file("dir/a.txt", b"abc");

    let file = wft.stat("dir/a.txt").await.unwrap().unwrap();
    assert_eq!((file.kind, file.entry.size), (EntryKind::File, 3));
    assert_eq!(
        wft.stat("dir").await.unwrap().unwrap().kind,
        EntryKind::Directory
    );
    assert!(wft.stat("dir/none").await.unwrap().is_none());
    assert!(wft.stat("none/child").await.unwrap().is_none());
}

#[tokio::test]
async fn upload_streams_the_body_and_keeps_unicode_names_raw() {
    let (server, wft) = connect().await;
    server.add_dir("docs");
    let content = vec![b'x'; 50_000];
    let sent = Arc::new(AtomicU64::new(0));
    let observed = Arc::clone(&sent);

    wft.upload(
        "docs",
        "файл ✓.txt",
        Cursor::new(content.clone()),
        content.len() as u64,
        Overwrite::Fail,
        move |bytes| {
            observed.store(bytes, Ordering::Relaxed);
            ControlFlow::Continue(())
        },
    )
    .await
    .unwrap();

    assert_eq!(
        server.file("docs/файл ✓.txt").as_deref(),
        Some(&content[..])
    );
    assert_eq!(sent.load(Ordering::Relaxed), content.len() as u64);
}

#[tokio::test]
async fn upload_clash_fails_or_replaces_through_the_trash() {
    let (server, wft) = connect().await;
    server.add_file("docs/a.txt", b"old");
    server.add_dir("docs/folder");

    let upload = |name: &'static str, overwrite| {
        let wft = wft.clone();
        async move {
            wft.upload(
                "docs",
                name,
                Cursor::new(b"new!".to_vec()),
                4,
                overwrite,
                continue_upload,
            )
            .await
        }
    };

    assert!(matches!(
        upload("a.txt", Overwrite::Fail).await,
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        upload("folder", Overwrite::Replace).await,
        Err(Error::IsDirectory(_))
    ));
    assert!(
        server
            .requests()
            .iter()
            .all(|request| !request.starts_with("POST /%2F"))
    );
    assert_eq!(server.file("docs/a.txt").as_deref(), Some(&b"old"[..]));

    upload("a.txt", Overwrite::Replace).await.unwrap();
    assert_eq!(server.file("docs/a.txt").as_deref(), Some(&b"new!"[..]));
    assert_eq!(server.trashed(), ["docs/a.txt"]);
}

#[tokio::test]
async fn upload_to_a_missing_folder_is_not_found() {
    let (server, wft) = connect().await;
    let result = wft
        .upload(
            "nope",
            "a.txt",
            Cursor::new(vec![1]),
            1,
            Overwrite::Fail,
            continue_upload,
        )
        .await;
    assert!(matches!(result, Err(Error::NotFound(_))));
    assert!(server.file_names().is_empty());
}

#[tokio::test]
async fn upload_stops_when_the_progress_callback_breaks() {
    let (server, wft) = connect().await;
    server.add_dir("docs");
    let content = vec![0; 1 << 20];

    let result = wft
        .upload(
            "docs",
            "big.bin",
            Cursor::new(content.clone()),
            content.len() as u64,
            Overwrite::Fail,
            |_| ControlFlow::Break(()),
        )
        .await;

    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
    assert!(server.file_names().is_empty());
}

#[tokio::test]
async fn upload_with_a_short_reader_fails_without_storing_a_file() {
    let (server, wft) = connect().await;
    server.add_dir("docs");
    let result = wft
        .upload(
            "docs",
            "a.txt",
            Cursor::new(vec![1, 2]),
            5,
            Overwrite::Fail,
            continue_upload,
        )
        .await;
    assert!(result.is_err());
    assert!(server.file_names().is_empty());
}

#[tokio::test]
async fn copy_and_move_file_check_clashes_and_use_one_request() {
    let (server, wft) = connect().await;
    server.add_file("a/x.txt", b"x");
    server.add_file("b/x.txt", b"other");
    server.add_dir("c");
    server.add_dir("a/folder");

    assert!(matches!(
        wft.copy_file("a/x.txt", "b", Overwrite::Fail).await,
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        wft.copy_file("a/x.txt", "a", Overwrite::Fail).await,
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        wft.copy_file("a/folder", "c", Overwrite::Fail).await,
        Err(Error::IsDirectory(_))
    ));
    assert!(matches!(
        wft.copy_file("a/none", "c", Overwrite::Fail).await,
        Err(Error::NotFound(_))
    ));
    assert!(matches!(
        wft.copy_file("a/x.txt", "missing", Overwrite::Fail).await,
        Err(Error::NotFound(_))
    ));
    assert!(
        server
            .requests()
            .iter()
            .all(|request| !request.starts_with("POST /api/"))
    );

    wft.copy_file("a/x.txt", "c", Overwrite::Fail)
        .await
        .unwrap();
    assert_eq!(server.file("c/x.txt").as_deref(), Some(&b"x"[..]));
    assert_eq!(server.file("a/x.txt").as_deref(), Some(&b"x"[..]));
    let posts = |name: &str| {
        server
            .requests()
            .iter()
            .filter(|request| request.starts_with(&format!("POST /api/{name}")))
            .count()
    };
    assert_eq!(posts("copy-files"), 1);

    wft.move_file("a/x.txt", "b", Overwrite::Replace)
        .await
        .unwrap();
    assert_eq!(server.file("b/x.txt").as_deref(), Some(&b"x"[..]));
    assert_eq!(server.file("a/x.txt"), None);
    assert_eq!(server.trashed(), ["b/x.txt"]);
    assert_eq!(posts("move-files"), 1);
    assert_eq!(server.file_names(), ["b/x.txt", "c/x.txt"]);
}

#[tokio::test]
async fn silent_server_failures_are_reported() {
    let (server, wft) = connect().await;
    server.add_file("a/x.txt", b"x");
    server.add_dir("b");
    server.state().ignore_copy_move = true;

    let copy = wft.copy_file("a/x.txt", "b", Overwrite::Fail).await;
    assert!(matches!(copy, Err(Error::NotApplied(path)) if path == "b/x.txt"));
    let moved = wft.move_file("a/x.txt", "b", Overwrite::Fail).await;
    assert!(matches!(moved, Err(Error::NotApplied(_))));
}

#[tokio::test]
async fn copy_dir_copies_the_whole_tree_and_merges() {
    let (server, wft) = connect().await;
    server.add_file("src/a.txt", b"a");
    server.add_file("src/sub/b.txt", b"b");
    server.add_file("src/sub/deep/c.txt", b"c");
    server.add_dir("src/empty");
    server.add_file("dst/keep.txt", b"keep");

    wft.copy_dir("src", "dst", Overwrite::Fail).await.unwrap();

    assert_eq!(
        server.file_names(),
        [
            "dst/a.txt",
            "dst/keep.txt",
            "dst/sub/b.txt",
            "dst/sub/deep/c.txt",
            "src/a.txt",
            "src/sub/b.txt",
            "src/sub/deep/c.txt",
        ],
    );
    assert!(server.has_dir("dst/empty"));
    assert!(matches!(
        wft.copy_dir("src", "dst", Overwrite::Fail).await,
        Err(Error::AlreadyExists(_))
    ));
}

#[tokio::test]
async fn move_dir_moves_files_and_trashes_the_source() {
    let (server, wft) = connect().await;
    server.add_file("src/a.txt", b"a");
    server.add_file("src/sub/b.txt", b"b");
    server.add_dir("parent");

    wft.move_dir("src", "parent/moved", Overwrite::Fail)
        .await
        .unwrap();

    assert_eq!(
        server.file_names(),
        ["parent/moved/a.txt", "parent/moved/sub/b.txt"]
    );
    assert!(!server.has_dir("src"));
    assert_eq!(server.trashed(), ["src"]);
}

#[tokio::test]
async fn directory_transfers_reject_nested_destinations() {
    let (server, wft) = connect().await;
    server.add_file("src/a.txt", b"a");

    for destination in ["src", "src/inside", ""] {
        let result = wft.move_dir("src", destination, Overwrite::Fail).await;
        assert!(
            matches!(result, Err(Error::InvalidPath(_))),
            "{destination:?}"
        );
    }
    assert!(matches!(
        wft.copy_dir("", "x", Overwrite::Fail).await,
        Err(Error::InvalidPath(_))
    ));
    assert_eq!(server.file_names(), ["src/a.txt"]);
}

#[tokio::test]
async fn download_resumes_from_an_offset() {
    let (server, wft) = connect().await;
    server.add_file("f.bin", b"0123456789");
    let path = "/storage/emulated/0/f.bin";

    let whole = wft.download(path, 0).await.unwrap();
    assert_eq!((whole.offset(), whole.total_size()), (0, Some(10)));
    assert_eq!(read_all(whole).await, b"0123456789");

    let tail = wft.download(path, 4).await.unwrap();
    assert_eq!((tail.offset(), tail.total_size()), (4, Some(10)));
    assert_eq!(read_all(tail).await, b"456789");

    server.state().ignore_range = true;
    let restarted = wft.download(path, 4).await.unwrap();
    assert_eq!((restarted.offset(), restarted.total_size()), (0, Some(10)));
    assert_eq!(read_all(restarted).await, b"0123456789");
}

#[tokio::test]
async fn download_reports_missing_files_and_unsatisfiable_ranges() {
    let (server, wft) = connect().await;
    server.add_file("f.bin", b"abc");

    let missing = wft.download("/storage/emulated/0/none.bin", 0).await;
    assert!(matches!(
        missing,
        Err(Error::HttpStatus { status: 404, .. })
    ));
    let past_end = wft.download("/storage/emulated/0/f.bin", 3).await;
    assert!(matches!(
        past_end,
        Err(Error::HttpStatus { status: 416, .. })
    ));
}
