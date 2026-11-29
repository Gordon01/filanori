//! Runs the write operations against a real phone.
//!
//! `WFT_ADDR=192.168.1.8:1234 cargo test -p wft --test live -- --ignored --nocapture`
//!
//! It only touches `Download/wft-live-test`, refuses to start when that folder
//! exists or the trash is not empty, and empties the trash when it finishes.

use std::{io::Cursor, net::SocketAddr, ops::ControlFlow};

use wft::{Error, Overwrite, Wft};

const SCRATCH: &str = "Download/wft-live-test";
const TRASH: &str = ".FileTransfer/.Trash";

async fn download(wft: &Wft, path: &str) -> Vec<u8> {
    let root = &wft.storages().selected_root().root_path;
    let mut download = wft.download(format!("{root}/{path}"), 0).await.unwrap();
    let mut content = Vec::new();
    while let Some(chunk) = download.chunk().await.unwrap() {
        content.extend_from_slice(&chunk);
    }
    content
}

async fn upload(wft: &Wft, directory: &str, name: &str, content: &[u8]) -> wft::Result<()> {
    wft.upload(
        directory,
        name,
        Cursor::new(content.to_vec()),
        content.len() as u64,
        Overwrite::Fail,
        |_| ControlFlow::Continue(()),
    )
    .await
}

async fn exercise(wft: &Wft) -> wft::Result<()> {
    wft.mkdir(SCRATCH).await?;
    assert!(matches!(
        wft.mkdir(SCRATCH).await,
        Err(Error::AlreadyExists(_))
    ));
    assert!(matches!(
        wft.mkdir("Download/wft-live-none/child").await,
        Err(Error::NotFound(_))
    ));

    let name = "файл ✓ #1.txt";
    let content: Vec<u8> = (0..300_000u32).flat_map(|n| n.to_le_bytes()).collect();
    upload(wft, SCRATCH, name, &content).await?;
    assert_eq!(download(wft, &format!("{SCRATCH}/{name}")).await, content);
    assert!(matches!(
        upload(wft, SCRATCH, name, b"x").await,
        Err(Error::AlreadyExists(_))
    ));

    let root = wft.storages().selected_root().root_path.clone();
    let tail = wft
        .download(format!("{root}/{SCRATCH}/{name}"), 1000)
        .await?;
    assert_eq!(
        (tail.offset(), tail.total_size()),
        (1000, Some(content.len() as u64))
    );

    let cancelled = wft
        .upload(
            SCRATCH,
            "cancelled.bin",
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
    println!(
        "after a cancelled upload: {:?}",
        wft.stat(format!("{SCRATCH}/cancelled.bin"))
            .await?
            .map(|stat| stat.entry.size),
    );
    if wft
        .stat(format!("{SCRATCH}/cancelled.bin"))
        .await?
        .is_some()
    {
        wft.trash([format!("{SCRATCH}/cancelled.bin")]).await?;
    }

    wft.mkdir(format!("{SCRATCH}/a")).await?;
    wft.mkdir(format!("{SCRATCH}/b")).await?;
    upload(wft, &format!("{SCRATCH}/a"), "one.txt", b"one").await?;
    upload(wft, &format!("{SCRATCH}/a"), "noext", b"none").await?;
    wft.copy_file(
        format!("{SCRATCH}/a/one.txt"),
        format!("{SCRATCH}/b"),
        Overwrite::Fail,
    )
    .await?;
    assert!(matches!(
        wft.copy_file(
            format!("{SCRATCH}/a/one.txt"),
            format!("{SCRATCH}/b"),
            Overwrite::Fail
        )
        .await,
        Err(Error::AlreadyExists(_))
    ));
    wft.copy_file(
        format!("{SCRATCH}/a/one.txt"),
        format!("{SCRATCH}/b"),
        Overwrite::Replace,
    )
    .await?;
    wft.move_file(
        format!("{SCRATCH}/a/noext"),
        format!("{SCRATCH}/b"),
        Overwrite::Fail,
    )
    .await?;
    assert!(wft.stat(format!("{SCRATCH}/a/noext")).await?.is_none());
    assert_eq!(download(wft, &format!("{SCRATCH}/b/noext")).await, b"none");

    wft.copy_dir(
        format!("{SCRATCH}/b"),
        format!("{SCRATCH}/c"),
        Overwrite::Fail,
    )
    .await?;
    wft.move_dir(
        format!("{SCRATCH}/c"),
        format!("{SCRATCH}/d"),
        Overwrite::Fail,
    )
    .await?;
    assert!(wft.stat(format!("{SCRATCH}/c")).await?.is_none());
    assert_eq!(download(wft, &format!("{SCRATCH}/d/one.txt")).await, b"one");

    wft.trash([SCRATCH]).await?;
    assert!(wft.stat(SCRATCH).await?.is_none());
    assert!(
        !wft.directory(TRASH).await?.directories.is_empty()
            || !wft.directory(TRASH).await?.files.is_empty()
    );
    Ok(())
}

#[tokio::test]
#[ignore = "needs a phone: set WFT_ADDR"]
async fn write_operations_against_a_phone() {
    let address: SocketAddr = std::env::var("WFT_ADDR")
        .expect("WFT_ADDR")
        .parse()
        .unwrap();
    let wft = Wft::new(address).await.unwrap();

    assert!(
        wft.stat(SCRATCH).await.unwrap().is_none(),
        "{SCRATCH} already exists"
    );
    let trash = wft.directory(TRASH).await.unwrap();
    assert!(
        trash.directories.is_empty() && trash.files.is_empty(),
        "the trash is not empty, and this test empties it",
    );

    let result = exercise(&wft).await;
    if wft.stat(SCRATCH).await.unwrap().is_some() {
        wft.trash([SCRATCH]).await.unwrap();
    }
    wft.empty_trash().await.unwrap();
    result.unwrap();

    let trash = wft.directory(TRASH).await.unwrap();
    assert!(trash.directories.is_empty() && trash.files.is_empty());
}
