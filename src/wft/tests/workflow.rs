//! Drives the client against the `wft-mock` simulator and, when asked, a phone.
//!
//! `WFT_ADDR=192.168.1.8:1234 cargo test -p wft --test workflow -- --ignored`
//!
//! On a phone the workflow only touches [`SCRATCH`] and trash items named with [`PREFIX`],
//! refuses to start when either exists, and permanently deletes them afterwards.

use std::{
    io::{self, Cursor},
    net::SocketAddr,
    ops::ControlFlow,
    sync::{Arc, Mutex},
};

use bytes::Bytes;
use futures_util::stream;
use tokio_util::io::StreamReader;
use wft::{Error, Overwrite, Stat, Wft};
use wft_mock::Server;

const PREFIX: &str = "wftr-";
const SCRATCH: &str = "Download/wftr-workflow";
const TRASH: &str = ".FileTransfer/.Trash";

fn absolute(wft: &Wft, path: &str) -> String {
    format!("{}/{path}", wft.root())
}

async fn download(wft: &Wft, path: &str, offset: u64) -> wft::Result<Vec<u8>> {
    let mut download = wft.download(path, offset).await?;
    let mut content = Vec::new();
    while let Some(chunk) = download.chunk().await? {
        content.extend_from_slice(&chunk);
    }
    Ok(content)
}

async fn upload(
    wft: &Wft,
    directory: &str,
    name: &str,
    content: &[u8],
    overwrite: Overwrite,
) -> wft::Result<()> {
    wft.upload(
        format!("{directory}/{name}"),
        Cursor::new(content.to_vec()),
        content.len() as u64,
        overwrite,
        |_| ControlFlow::Continue(()),
    )
    .await
}

async fn own_trash(wft: &Wft) -> wft::Result<Vec<String>> {
    let trash = wft.directory(TRASH).await?;
    let mut names: Vec<String> = (trash.directories.iter().map(|entry| &entry.name))
        .chain(trash.files.iter().map(|entry| &entry.name))
        .filter(|name| name.starts_with(PREFIX))
        .cloned()
        .collect();
    names.sort();
    Ok(names)
}

/// Every public operation in one pass, checked only through the client.
async fn workflow(wft: &Wft) -> wft::Result<()> {
    assert!(!wft.app_info().await?.version.is_empty());
    assert!(wft.trash_paths().await?.root.ends_with(TRASH));
    wft.storage_flags().await?;

    wft.mkdir(SCRATCH).await?;
    assert!(matches!(
        wft.mkdir(SCRATCH).await,
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        wft.mkdir(format!("{SCRATCH}/none/child")).await,
        Err(Error::NotFound(_))
    ));
    upload(wft, &format!("{SCRATCH}/new"), "a", b"a", Overwrite::Fail).await?;
    assert_eq!(
        wft.stat(format!("{SCRATCH}/new/a")).await?,
        Some(Stat::File { size: 1 })
    );

    let name = "wftr-файл ✓ #1.txt";
    let path = format!("{SCRATCH}/{name}");
    let content: Vec<u8> = (0..300_000u32).flat_map(u32::to_le_bytes).collect();
    upload(wft, SCRATCH, name, &content, Overwrite::Fail).await?;
    assert_eq!(download(wft, &path, 0).await?, content);
    assert_eq!(download(wft, &path, 1000).await?, content[1000..]);
    assert_eq!(
        wft.stat(&path).await?,
        Some(Stat::File {
            size: content.len() as u64
        })
    );
    assert!(matches!(
        upload(wft, SCRATCH, name, b"x", Overwrite::Fail).await,
        Err(Error::AlreadyExists(_))
    ));
    upload(wft, SCRATCH, name, b"replaced", Overwrite::Replace).await?;
    assert_eq!(download(wft, &path, 0).await?, b"replaced");
    assert_eq!(own_trash(wft).await?, [name]);

    let cancelled = wft
        .upload(
            format!("{SCRATCH}/wftr-cancelled.bin"),
            Cursor::new(vec![0; 4 << 20]),
            4 << 20,
            Overwrite::Fail,
            |sent| {
                if sent > 1 << 20 {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
        )
        .await;
    assert!(matches!(cancelled, Err(Error::Cancelled)), "{cancelled:?}");
    // The server keeps the partial file, and the client trashes it.
    assert!(
        wft.stat(format!("{SCRATCH}/wftr-cancelled.bin"))
            .await?
            .is_none()
    );
    assert!(
        own_trash(wft)
            .await?
            .contains(&"wftr-cancelled.bin".to_owned())
    );

    let (a, b) = (format!("{SCRATCH}/a"), format!("{SCRATCH}/b"));
    wft.mkdir(&a).await?;
    wft.mkdir(&b).await?;
    wft.mkdir(format!("{a}/sub")).await?;
    upload(wft, &a, "wftr-one.txt", b"one", Overwrite::Fail).await?;
    upload(wft, &a, "wftr-noext", b"none", Overwrite::Fail).await?;
    upload(
        wft,
        &format!("{a}/sub"),
        "deep.txt",
        b"deep",
        Overwrite::Fail,
    )
    .await?;

    wft.copy_file(
        format!("{a}/wftr-one.txt"),
        format!("{b}/wftr-one.txt"),
        Overwrite::Fail,
    )
    .await?;
    assert!(matches!(
        wft.copy_file(
            format!("{a}/wftr-one.txt"),
            format!("{b}/wftr-one.txt"),
            Overwrite::Fail
        )
        .await,
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        wft.copy_file(format!("{a}/sub"), format!("{b}/sub"), Overwrite::Fail)
            .await,
        Err(Error::IsDirectory(_))
    ));
    wft.copy_file(
        format!("{a}/wftr-one.txt"),
        format!("{b}/wftr-one.txt"),
        Overwrite::Replace,
    )
    .await?;
    wft.move_file(
        format!("{a}/wftr-noext"),
        format!("{b}/wftr-noext"),
        Overwrite::Fail,
    )
    .await?;
    assert!(wft.stat(format!("{a}/wftr-noext")).await?.is_none());
    assert_eq!(download(wft, &format!("{b}/wftr-noext"), 0).await?, b"none");
    assert_eq!(
        download(wft, &format!("{b}/wftr-one.txt"), 0).await?,
        b"one"
    );

    let (c, d) = (format!("{SCRATCH}/wftr-c"), format!("{SCRATCH}/d"));
    wft.copy_dir(&a, &c, Overwrite::Fail).await?;
    assert!(matches!(
        wft.copy_dir(&a, &c, Overwrite::Fail).await,
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        wft.move_dir(&a, format!("{a}/sub/inside"), Overwrite::Fail)
            .await,
        Err(Error::InvalidPath(_))
    ));
    wft.move_dir(&c, &d, Overwrite::Fail).await?;
    assert!(wft.stat(&c).await?.is_none());
    assert_eq!(
        download(wft, &format!("{d}/wftr-one.txt"), 0).await?,
        b"one"
    );
    assert_eq!(
        download(wft, &format!("{d}/sub/deep.txt"), 0).await?,
        b"deep"
    );
    assert!(wft.stat(format!("{a}/sub/deep.txt")).await?.is_some());

    wft.trash([SCRATCH]).await?;
    assert!(wft.stat(SCRATCH).await?.is_none());
    assert!(own_trash(wft).await?.contains(&"wftr-workflow".to_owned()));
    Ok(())
}

async fn connect(server: &Server) -> Wft {
    let wft = Wft::new(server.address).await.unwrap();
    server.add_dir("Download");
    server.take_requests();
    wft
}

#[tokio::test]
async fn workflow_against_the_simulator() {
    let server = Server::start();
    let wft = connect(&server).await;
    workflow(&wft).await.unwrap();
    assert!(server.file_names().is_empty());
    wft.empty_trash().await.unwrap();
    assert!(server.trash_names().is_empty());
}

#[tokio::test]
#[ignore = "needs a phone: set WFT_ADDR"]
async fn workflow_against_a_phone() {
    let address: SocketAddr = std::env::var("WFT_ADDR")
        .expect("WFT_ADDR")
        .parse()
        .unwrap();
    let wft = Wft::new(address).await.unwrap();
    assert!(
        wft.stat(SCRATCH).await.unwrap().is_none(),
        "{SCRATCH} exists"
    );
    assert!(
        own_trash(&wft).await.unwrap().is_empty(),
        "the trash holds {PREFIX}*"
    );

    // A spawned task turns a failed assertion into an error, so the cleanup still runs.
    let client = wft.clone();
    let result = tokio::spawn(async move { workflow(&client).await }).await;
    if wft.stat(SCRATCH).await.unwrap().is_some() {
        wft.trash([SCRATCH]).await.unwrap();
    }
    let leftovers: Vec<String> = (own_trash(&wft).await.unwrap().iter())
        .map(|name| absolute(&wft, &format!("{TRASH}/{name}")))
        .collect();
    reqwest::Client::new()
        .post(format!("http://{address}/api/delete-permanently"))
        .header("Content-Type", "application/json")
        .body(serde_json::json!({ "filePaths": leftovers }).to_string())
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    result.unwrap().unwrap();
    assert!(own_trash(&wft).await.unwrap().is_empty());
}

#[tokio::test]
async fn invalid_paths_and_failed_checks_send_no_change() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.add_file("a/x.txt", b"x");
    server.add_file("b/x.txt", b"other");
    server.add_dir("c");
    server.take_requests();

    for invalid in ["", "/", "a/../x"] {
        assert!(
            matches!(wft.mkdir(invalid).await, Err(Error::InvalidPath(_))),
            "{invalid:?}"
        );
    }
    assert!(matches!(
        wft.trash(["a/x.txt", "/"]).await,
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        wft.copy_dir("", "x", Overwrite::Fail).await,
        Err(Error::InvalidPath(_))
    ));
    assert!(matches!(
        wft.move_file("a/x.txt", "c/y.txt", Overwrite::Fail).await,
        Err(Error::RenameUnsupported(path)) if path == "c/y.txt"
    ));
    for invalid in ["", "/", "a/../x", "a/x\n"] {
        assert!(
            matches!(wft.download(invalid, 0).await, Err(Error::InvalidPath(_))),
            "{invalid:?}"
        );
    }
    for invalid in ["", "/", "a/", "a/.", "a/..", "a/name\""] {
        assert!(
            matches!(
                wft.upload(
                    invalid,
                    Cursor::new(b"x".to_vec()),
                    1,
                    Overwrite::Fail,
                    |_| ControlFlow::Continue(())
                )
                .await,
                Err(Error::InvalidPath(_))
            ),
            "{invalid:?}"
        );
    }
    assert!(
        server.take_requests().is_empty(),
        "invalid paths must not reach the server"
    );

    let checks = [
        wft.copy_file("a/x.txt", "b/x.txt", Overwrite::Fail).await,
        wft.copy_file("a/x.txt", "a/x.txt", Overwrite::Fail).await,
        wft.copy_file("a/none", "c/none", Overwrite::Fail).await,
        wft.copy_file("c", "a/c", Overwrite::Fail).await,
        wft.move_dir("a", "a", Overwrite::Fail).await,
    ];
    assert!(checks.iter().all(Result::is_err), "{checks:?}");
    assert!(
        server
            .take_requests()
            .iter()
            .all(|request| request.starts_with("GET ") || request.starts_with("HEAD "))
    );
    assert_eq!(server.file_names(), ["a/x.txt", "b/x.txt"]);
}

#[tokio::test]
async fn a_copy_or_move_the_server_ignored_is_not_applied() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.add_file("a/x.txt", b"x");
    server.add_dir("b");
    server.ignore_copy_move(true);

    let copy = wft.copy_file("a/x.txt", "b/x.txt", Overwrite::Fail).await;
    assert!(matches!(copy, Err(Error::NotApplied(path)) if path == "b/x.txt"));
    let moved = wft.move_file("a/x.txt", "b/x.txt", Overwrite::Fail).await;
    assert!(matches!(moved, Err(Error::NotApplied(_))));
}

#[tokio::test]
async fn directory_transfers_check_conflicts_and_ignored_batches() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.add_file("source/a", b"a");
    server.add_file("source/b", b"b");
    server.add_file("destination/b", b"old");
    server.take_requests();

    assert!(matches!(
        wft.copy_dir("source", "destination", Overwrite::Fail).await,
        Err(Error::AlreadyExists(path)) if path == "destination/b"
    ));
    assert_eq!(server.file("destination/b").as_deref(), Some(&b"old"[..]));
    assert!(
        server
            .take_requests()
            .iter()
            .all(|request| !request.starts_with("POST /api/copy-files"))
    );

    server.ignore_copy_move(true);
    assert!(matches!(
        wft.move_dir("source", "other", Overwrite::Fail).await,
        Err(Error::NotApplied(path)) if path.starts_with("other/")
    ));
    assert_eq!(
        server.file_names(),
        ["destination/b", "source/a", "source/b"]
    );
}

#[tokio::test]
async fn directory_copy_batches_files_per_folder() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.add_file("source/a", b"a");
    server.add_file("source/b", b"b");
    server.add_file("source/sub/c", b"c");
    server.take_requests();

    wft.copy_dir("source", "destination", Overwrite::Fail)
        .await
        .unwrap();
    assert_eq!(
        server.file_names(),
        [
            "destination/a",
            "destination/b",
            "destination/sub/c",
            "source/a",
            "source/b",
            "source/sub/c",
        ]
    );
    assert_eq!(
        server
            .take_requests()
            .iter()
            .filter(|request| request.starts_with("POST /api/copy-files"))
            .count(),
        2
    );
}

#[tokio::test]
async fn uploads_check_the_target_without_listing_its_folder() {
    let server = Server::start();
    let wft = connect(&server).await;
    let put = |overwrite| {
        wft.upload(
            "Download/a",
            Cursor::new(b"x".to_vec()),
            1,
            overwrite,
            |_| ControlFlow::Continue(()),
        )
    };
    put(Overwrite::Fail).await.unwrap();
    assert!(matches!(
        put(Overwrite::Fail).await,
        Err(Error::AlreadyExists(_))
    ));
    put(Overwrite::Replace).await.unwrap();
    let folder = format!("GET /api/directory{}", absolute(&wft, "Download"));
    let requests = server.take_requests();
    assert!(
        requests.iter().all(|request| *request != folder),
        "{requests:#?}"
    );
    assert!(requests.iter().any(|request| request.starts_with("HEAD ")));
}

#[tokio::test]
async fn file_copies_and_moves_list_neither_folder() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.add_file("a/x.txt", b"x");
    server.add_file("a/y.txt", b"y");
    server.take_requests();
    wft.copy_file("a/x.txt", "b/new/x.txt", Overwrite::Fail)
        .await
        .unwrap();
    wft.move_file("a/y.txt", "b/new/y.txt", Overwrite::Fail)
        .await
        .unwrap();
    assert_eq!(
        server.file_names(),
        ["a/x.txt", "b/new/x.txt", "b/new/y.txt"]
    );
    let requests = server.take_requests();
    for folder in ["a", "b/new"] {
        let listing = format!("GET /api/directory{}", absolute(&wft, folder));
        assert!(!requests.contains(&listing), "{requests:#?}");
    }
}

#[tokio::test]
async fn a_short_upload_reader_stores_nothing() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.add_dir("docs");
    let result = wft
        .upload(
            "docs/a.txt",
            Cursor::new(vec![1, 2]),
            5,
            Overwrite::Fail,
            |_| ControlFlow::Continue(()),
        )
        .await;
    assert!(result.is_err());
    assert!(server.file_names().is_empty());
}

#[tokio::test]
async fn upload_progress_reports_cumulative_bytes() {
    let server = Server::start();
    let wft = connect(&server).await;
    let content = vec![1; 32 * 1024];
    let updates = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&updates);
    wft.upload(
        "Download/progress",
        Cursor::new(content.clone()),
        content.len() as u64,
        Overwrite::Fail,
        move |sent| {
            observed.lock().unwrap().push(sent);
            ControlFlow::Continue(())
        },
    )
    .await
    .unwrap();

    let updates = updates.lock().unwrap();
    assert!(updates.iter().all(|&sent| sent > 0));
    assert!(updates.windows(2).all(|pair| pair[0] < pair[1]));
    assert_eq!(updates.last(), Some(&(content.len() as u64)));
    assert_eq!(server.file("Download/progress"), Some(content));
}

#[tokio::test]
async fn interrupted_upload_reopens_and_replaces_only_its_partial_file() {
    let server = Server::start();
    let wft = connect(&server).await;
    let content = vec![7; 64 * 1024];
    server.fail_uploads(1, false);
    let reopens = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = Arc::clone(&reopens);
    let positions = Arc::new(Mutex::new(Vec::new()));
    let observed_positions = Arc::clone(&positions);
    let retry_content = content.clone();
    wft.upload_replayable(
        "Download/retry",
        Cursor::new(content.clone()),
        content.len() as u64,
        Overwrite::Fail,
        move |bytes| {
            observed_positions.lock().unwrap().push(bytes);
            ControlFlow::Continue(())
        },
        move || {
            observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            std::future::ready(Ok(Cursor::new(retry_content.clone())))
        },
    )
    .await
    .unwrap();
    assert_eq!(server.file("Download/retry"), Some(content));
    assert_eq!(server.trash_names(), ["retry"]);
    assert_eq!(reopens.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert!(
        positions
            .lock()
            .unwrap()
            .windows(2)
            .any(|window| window[0] > 0 && window[1] == 0),
        "progress should reset before replaying an upload"
    );
}

#[tokio::test]
async fn a_lost_upload_response_does_not_repeat_a_completed_upload() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.fail_uploads(1, true);
    wft.upload_replayable(
        "Download/complete",
        Cursor::new(b"complete".to_vec()),
        8,
        Overwrite::Fail,
        |_| ControlFlow::Continue(()),
        || async { panic!("completed uploads must not be replayed") },
    )
    .await
    .unwrap();
    assert_eq!(
        server.file("Download/complete").as_deref(),
        Some(&b"complete"[..])
    );
    assert!(server.trash_names().is_empty());
}

#[tokio::test]
async fn upload_verification_retries_without_reuploading() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.fail_upload_checks(2);
    wft.upload(
        "Download/check",
        Cursor::new(b"ok".to_vec()),
        2,
        Overwrite::Fail,
        |_| ControlFlow::Continue(()),
    )
    .await
    .unwrap();
    assert_eq!(server.file("Download/check").as_deref(), Some(&b"ok"[..]));
    assert_eq!(
        server
            .take_requests()
            .iter()
            .filter(|request| request.starts_with("POST "))
            .count(),
        1
    );
}

#[tokio::test]
async fn upload_retries_are_bounded_and_leave_no_partial_file() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.fail_uploads(10, false);
    let content = vec![4; 32 * 1024];
    let retry_content = content.clone();
    let result = wft
        .upload_replayable(
            "Download/fail",
            Cursor::new(content),
            retry_content.len() as u64,
            Overwrite::Fail,
            |_| ControlFlow::Continue(()),
            move || std::future::ready(Ok(Cursor::new(retry_content.clone()))),
        )
        .await;
    assert!(
        matches!(result, Err(Error::NetworkFailure(_))),
        "{result:?}"
    );
    assert!(server.file("Download/fail").is_none());
    assert_eq!(server.trash_names().len(), 3);
}

#[tokio::test]
async fn server_errors_are_retried_without_keeping_a_stored_file() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.fail_uploads_with_status(1, 500);
    let content = vec![5; 32 * 1024];
    let retry_content = content.clone();
    wft.upload_replayable(
        "Download/retried",
        Cursor::new(content.clone()),
        content.len() as u64,
        Overwrite::Fail,
        |_| ControlFlow::Continue(()),
        move || std::future::ready(Ok(Cursor::new(retry_content.clone()))),
    )
    .await
    .unwrap();
    assert_eq!(server.file("Download/retried"), Some(content));
    assert_eq!(server.trash_names().len(), 1);

    server.fail_uploads_with_status(10, 500);
    let content = vec![6; 32 * 1024];
    let retry_content = content.clone();
    let result = wft
        .upload_replayable(
            "Download/exhausted",
            Cursor::new(content.clone()),
            content.len() as u64,
            Overwrite::Fail,
            |_| ControlFlow::Continue(()),
            move || std::future::ready(Ok(Cursor::new(retry_content.clone()))),
        )
        .await;
    assert!(
        matches!(result, Err(Error::HttpStatus { status: 500, .. })),
        "{result:?}"
    );
    assert!(server.file("Download/exhausted").is_none());

    server.fail_uploads_with_status(1, 500);
    let result = wft
        .upload(
            "Download/once",
            Cursor::new(vec![7; 32 * 1024]),
            32 * 1024,
            Overwrite::Fail,
            |_| ControlFlow::Continue(()),
        )
        .await;
    assert!(
        matches!(result, Err(Error::HttpStatus { status: 500, .. })),
        "{result:?}"
    );
    assert!(server.file("Download/once").is_none());
}

#[tokio::test]
async fn replayable_upload_does_not_retry_source_errors_or_cancellation() {
    let server = Server::start();
    let wft = connect(&server).await;
    let reader = || {
        StreamReader::new(stream::iter([Err::<Bytes, _>(io::Error::other(
            "source failed",
        ))]))
    };
    let result = wft
        .upload_replayable(
            "Download/source-error",
            reader(),
            1,
            Overwrite::Fail,
            |_| ControlFlow::Continue(()),
            || async { panic!("source errors must not be replayed") },
        )
        .await;
    assert!(matches!(result, Err(Error::UploadSource(_))), "{result:?}");

    let result = wft
        .upload_replayable(
            "Download/cancelled",
            Cursor::new(vec![1; 32 * 1024]),
            32 * 1024,
            Overwrite::Fail,
            |_| ControlFlow::Break(()),
            || async { panic!("cancelled uploads must not be replayed") },
        )
        .await;
    assert!(matches!(result, Err(Error::Cancelled)), "{result:?}");
}

#[tokio::test]
async fn upload_reports_failure_to_reopen_the_source() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.fail_uploads(1, false);
    let result = wft
        .upload_replayable(
            "Download/reopen",
            Cursor::new(vec![2; 32 * 1024]),
            32 * 1024,
            Overwrite::Fail,
            |_| ControlFlow::Continue(()),
            || async {
                Err(Error::UploadSource(Box::new(io::Error::other(
                    "source disappeared",
                ))))
            },
        )
        .await;
    let Error::UploadRecovery { error, recovery } = result.unwrap_err() else {
        panic!("expected the original failure and the reopen failure");
    };
    assert!(matches!(*error, Error::NetworkFailure(_)));
    let Error::UploadSource(source) = *recovery else {
        panic!("expected a source error")
    };
    assert_eq!(
        source.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::Other
    );
    assert!(source.to_string().contains("source disappeared"));
    assert!(server.file("Download/reopen").is_none());
}

#[tokio::test]
async fn an_upload_reader_error_is_not_cancellation() {
    let server = Server::start();
    let wft = connect(&server).await;
    let reader = StreamReader::new(stream::iter([Err::<Bytes, _>(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "source failed",
    ))]));
    let error = wft
        .upload("Download/error", reader, 1, Overwrite::Fail, |_| {
            ControlFlow::Continue(())
        })
        .await
        .unwrap_err();
    let Error::UploadSource(source) = error else {
        panic!("{error:?}")
    };
    assert_eq!(
        source.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::PermissionDenied
    );
    assert_eq!(source.to_string(), "source failed");
    assert!(server.file("Download/error").is_none());
}

#[tokio::test]
async fn recovery_failure_retains_the_original_transfer_error() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.fail_uploads(1, false);
    server.fail_upload_checks(3);
    let error = wft
        .upload_replayable(
            "Download/error",
            Cursor::new(vec![1; 32768]),
            32768,
            Overwrite::Fail,
            |_| ControlFlow::Continue(()),
            || async { panic!("failed recovery must not replay the upload") },
        )
        .await
        .unwrap_err();
    let Error::UploadRecovery { error, recovery } = error else {
        panic!("expected both transfer and recovery errors");
    };
    let Error::NetworkFailure(original) = *error else {
        panic!("{error:?}")
    };
    let Error::NetworkFailure(recovery) = *recovery else {
        panic!("{recovery:?}")
    };
    assert_ne!(
        format!("{original:?}"),
        format!("{recovery:?}"),
        "the original and recovery network diagnostics should remain distinct"
    );
    assert!(server.file("Download/error").is_some());
}

#[tokio::test]
async fn download_restarts_when_range_is_ignored_and_reports_statuses() {
    let server = Server::start();
    let wft = connect(&server).await;
    server.add_file("f.bin", b"0123456789");

    server.ignore_range(true);
    let restarted = wft.download("f.bin", 4).await.unwrap();
    assert_eq!((restarted.offset(), restarted.total_size()), (0, Some(10)));
    assert_eq!(download(&wft, "f.bin", 4).await.unwrap(), b"0123456789");
    server.ignore_range(false);

    assert!(matches!(
        download(&wft, "none.bin", 0).await,
        Err(Error::HttpStatus { status: 404, .. })
    ));
    assert!(matches!(
        download(&wft, "f.bin", 10).await,
        Err(Error::HttpStatus { status: 416, .. })
    ));
}
