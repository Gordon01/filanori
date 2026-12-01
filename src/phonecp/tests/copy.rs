use std::{
    path::Path,
    process::{Command, Output},
};

use tempfile::TempDir;
use wft_mock::Server;

fn copy(source: &str, destination: &str, state: &Path, policy: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_phonecp"))
        .args([
            "copy",
            source,
            destination,
            "--non-interactive",
            "--on-conflict",
            policy,
            "--state-dir",
        ])
        .arg(state)
        .output()
        .unwrap()
}

fn success(output: Output) {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn phone(server: &Server, path: &str) -> String {
    format!("/{}/{path}", server.address)
}

fn manifest(state: &Path) -> serde_json::Value {
    let path = std::fs::read_dir(state)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn journal(state: &Path) -> std::path::PathBuf {
    std::fs::read_dir(state)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "jsonl"))
        .unwrap()
}

#[test]
fn default_state_directory_ignores_legacy_sessions() {
    let workspace = TempDir::new().unwrap();
    let source = workspace.path().join("source");
    let destination = workspace.path().join("destination");
    let home = workspace.path().join("home");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("a"), b"a").unwrap();

    for xdg in [false, true] {
        let base = if xdg {
            workspace.path().join("xdg")
        } else {
            home.join(".local/state")
        };
        let legacy = base.join("fast-sync");
        std::fs::create_dir_all(&legacy).unwrap();
        std::fs::write(legacy.join("untouched"), b"legacy").unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_phonecp"));
        command
            .arg("copy")
            .arg(&source)
            .arg(&destination)
            .args(["--non-interactive", "--on-conflict", "replace"])
            .env("HOME", &home)
            .env_remove("XDG_STATE_HOME");
        if xdg {
            command.env("XDG_STATE_HOME", &base);
        }
        success(command.output().unwrap());
        assert_eq!(manifest(&base.join("phonecp"))["files"][0]["path"], "a");
        assert!(journal(&base.join("phonecp")).is_file());
        assert_eq!(std::fs::read_dir(&legacy).unwrap().count(), 1);
        assert_eq!(std::fs::read(legacy.join("untouched")).unwrap(), b"legacy");
    }
}

#[test]
fn recursive_copy_across_all_endpoint_pairs_and_single_file() {
    let workspace = TempDir::new().unwrap();
    let state = workspace.path().join("state");
    let local = workspace.path().join("source");
    std::fs::create_dir_all(local.join("nested/empty")).unwrap();
    std::fs::write(local.join("nested/a #%.txt"), b"content").unwrap();
    std::fs::write(local.join("zero"), b"").unwrap();
    let a = Server::start();
    let b = Server::start();

    success(copy(
        local.to_str().unwrap(),
        &phone(&a, "tree"),
        &state,
        "fail",
    ));
    assert_eq!(
        a.file("tree/nested/a #%.txt").as_deref(),
        Some(&b"content"[..])
    );
    assert!(a.has_dir("tree/nested/empty"));

    success(copy(&phone(&a, "tree"), &phone(&b, "copy"), &state, "fail"));
    assert_eq!(
        b.file("copy/nested/a #%.txt").as_deref(),
        Some(&b"content"[..])
    );
    assert_eq!(b.file("copy/zero").as_deref(), Some(&b""[..]));
    assert!(b.has_dir("copy/nested/empty"));

    let output = workspace.path().join("output");
    success(copy(
        &phone(&b, "copy"),
        output.to_str().unwrap(),
        &state,
        "fail",
    ));
    assert_eq!(
        std::fs::read(output.join("nested/a #%.txt")).unwrap(),
        b"content"
    );
    assert!(output.join("nested/empty").is_dir());

    let single = workspace.path().join("single");
    success(copy(
        &phone(&b, "copy/nested/a #%.txt"),
        single.to_str().unwrap(),
        &state,
        "fail",
    ));
    assert_eq!(std::fs::read(single.join("a #%.txt")).unwrap(), b"content");
    success(copy(
        local.join("zero").to_str().unwrap(),
        &phone(&a, "single"),
        &state,
        "fail",
    ));
    assert_eq!(a.file("single/zero").as_deref(), Some(&b""[..]));
}

#[test]
fn interrupted_uploads_retry_for_local_and_phone_sources() {
    let workspace = TempDir::new().unwrap();
    let state = workspace.path().join("state");
    let local = workspace.path().join("source");
    std::fs::create_dir(&local).unwrap();
    let content = vec![3; 64 * 1024];
    std::fs::write(local.join("file"), &content).unwrap();
    let source = Server::start();
    let destination = Server::start();
    source.fail_uploads(1, false);
    success(copy(
        local.to_str().unwrap(),
        &phone(&source, "tree"),
        &state,
        "fail",
    ));
    assert_eq!(source.file("tree/file"), Some(content.clone()));
    destination.fail_uploads(1, false);
    success(copy(
        &phone(&source, "tree"),
        &phone(&destination, "tree"),
        &state,
        "fail",
    ));
    assert_eq!(destination.file("tree/file"), Some(content));
}

#[test]
fn exhausted_upload_verification_reports_a_concise_error() {
    let workspace = TempDir::new().unwrap();
    let local = workspace.path().join("source");
    std::fs::create_dir(&local).unwrap();
    std::fs::write(local.join("file"), b"content").unwrap();
    let destination = Server::start();
    destination.fail_upload_checks(3);
    let output = copy(
        local.to_str().unwrap(),
        &phone(&destination, "tree"),
        &workspace.path().join("state"),
        "fail",
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Cannot copy \"file\""), "{stderr}");
    assert!(
        stderr.contains("rerun the same command to resume"),
        "{stderr}"
    );
    assert_eq!(
        stderr.matches(&destination.address.to_string()).count(),
        1,
        "{stderr}"
    );
    assert!(
        stderr.contains("upload accepted but could not be verified"),
        "{stderr}"
    );
    assert!(stderr.contains("could not be verified"), "{stderr}");
    assert!(!stderr.contains("Copy complete"), "{stderr}");
    assert!(!stderr.contains("Caused by:"), "{stderr}");
    assert!(!stderr.contains("/api/directory/"), "{stderr}");
    assert_eq!(
        destination.file("tree/file").as_deref(),
        Some(&b"content"[..])
    );
}

#[test]
fn verbose_errors_preserve_technical_causes_and_work_before_or_after_subcommands() {
    let server = Server::start();
    let address = server.address.to_string();
    drop(server);
    for args in [
        vec!["storage-info", &address],
        vec!["--verbose", "storage-info", &address],
        vec!["storage-info", &address, "--verbose"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_phonecp"))
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Cannot read storage information"),
            "{stderr}"
        );
        if args.contains(&"--verbose") {
            assert!(stderr.contains("http://"), "{stderr}");
            assert!(stderr.contains("Connection refused"), "{stderr}");
        } else {
            assert!(
                stderr.contains("could not connect to the phone"),
                "{stderr}"
            );
            assert!(stderr.contains("file-transfer server"), "{stderr}");
            assert!(!stderr.contains("http://"), "{stderr}");
        }
    }
}

#[test]
fn resume_never_lists_source_or_checks_completed_files_then_completed_run_rescans() {
    let workspace = TempDir::new().unwrap();
    let state = workspace.path().join("state");
    let a = Server::start();
    let b = Server::start();
    a.add_file("source/a", b"first");
    a.add_file("source/b", b"second");
    b.add_file("destination/b", b"clash");
    let source = phone(&a, "source");
    let destination = phone(&b, "destination");

    let failed = copy(&source, &destination, &state, "fail");
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("already exist in the destination"));
    assert!(
        b.file("destination/a").is_none(),
        "fail must stop before copying"
    );

    // The decision is taken when the session starts; keep only the first file's records to
    // leave the durable state of a run interrupted after copying `a`.
    success(copy(&source, &destination, &state, "replace"));
    assert_eq!(b.file("destination/b").as_deref(), Some(&b"second"[..]));
    let records = std::fs::read_to_string(journal(&state)).unwrap();
    let mut kept = String::new();
    for line in records.lines() {
        kept.push_str(line);
        kept.push('\n');
        let record: serde_json::Value = serde_json::from_str(line).unwrap();
        if record["event"] == "file" && record["state"] == "done" {
            break;
        }
    }
    std::fs::write(journal(&state), kept).unwrap();
    b.add_file("destination/b", b"clash");

    a.add_file("source/a", b"changed source");
    b.add_file("destination/a", b"do not inspect or replace");
    a.add_file("source/c", b"new file outside the snapshot");
    a.take_requests();
    b.take_requests();
    success(copy(&source, &destination, &state, "fail"));
    let source_requests = a.take_requests();
    let destination_requests = b.take_requests();
    assert!(
        !source_requests
            .iter()
            .any(|r| r.contains("directory") || r.ends_with("/source/a")),
        "{source_requests:?}"
    );
    assert!(
        !destination_requests
            .iter()
            .any(|r| r.ends_with("/destination/a")),
        "{destination_requests:?}"
    );
    assert_eq!(
        b.file("destination/a").as_deref(),
        Some(&b"do not inspect or replace"[..])
    );
    assert_eq!(b.file("destination/b").as_deref(), Some(&b"second"[..]));
    assert!(b.file("destination/c").is_none());

    success(copy(&source, &destination, &state, "skip"));
    assert_eq!(
        b.file("destination/c").as_deref(),
        Some(&b"new file outside the snapshot"[..])
    );
    assert!(a.take_requests().iter().any(|r| r.contains("directory")));

    let output = Command::new(env!("CARGO_BIN_EXE_phonecp"))
        .args([
            "copy",
            &source,
            &destination,
            "--non-interactive",
            "--state-dir",
        ])
        .arg(&state)
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "A completed session must not carry skip/replace-all into a new snapshot"
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("already exist in the destination"));
}

#[test]
fn a_source_file_missing_on_resume_is_skipped() {
    let workspace = TempDir::new().unwrap();
    let state = workspace.path().join("state");
    let a = Server::start();
    let b = Server::start();
    a.add_file("source/a", b"first");
    a.add_file("source/b", b"second");
    let source = phone(&a, "source");
    let destination = phone(&b, "destination");

    success(copy(&source, &destination, &state, "fail"));
    let records = std::fs::read_to_string(journal(&state)).unwrap();
    let mut kept = String::new();
    for line in records.lines() {
        kept.push_str(line);
        kept.push('\n');
        let record: serde_json::Value = serde_json::from_str(line).unwrap();
        if record["event"] == "file" && record["state"] == "done" {
            break;
        }
    }
    std::fs::write(journal(&state), kept).unwrap();
    assert!(a.remove_file("source/b"));
    b.remove_file("destination/b");

    let output = copy(&source, &destination, &state, "fail");
    success(output.clone());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Resuming session: 1/2 files already processed (0 skipped)"));
    assert!(stderr.contains("source disappeared"));
    assert!(b.file("destination/b").is_none());
    assert!(
        std::fs::read_to_string(journal(&state))
            .unwrap()
            .lines()
            .any(|line| line.contains(r#""state":"skipped""#))
    );
}

#[test]
fn chunks_fit_destination_space_and_resume_after_space_is_freed() {
    let workspace = TempDir::new().unwrap();
    let state = workspace.path().join("state");
    let a = Server::start();
    let b = Server::start();
    a.add_file("source/a", b"123456");
    a.add_file("source/b", b"12345");
    a.add_file("source/c", b"1234");
    b.set_available_bytes((256 << 20) + 10);
    let source = phone(&a, "source");
    let destination = phone(&b, "destination");

    let output = copy(&source, &destination, &state, "fail");
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("1 files (5 B) remain"));
    assert_eq!(b.file("destination/a").as_deref(), Some(&b"123456"[..]));
    assert!(b.file("destination/b").is_none());
    assert_eq!(b.file("destination/c").as_deref(), Some(&b"1234"[..]));

    b.set_available_bytes(32 << 30);
    success(copy(&source, &destination, &state, "fail"));
    assert_eq!(b.file("destination/b").as_deref(), Some(&b"12345"[..]));
}

#[test]
fn a_started_upload_is_restarted_even_with_fail_policy() {
    let workspace = TempDir::new().unwrap();
    let state = workspace.path().join("state");
    let a = Server::start();
    let b = Server::start();
    a.add_file("source/a", b"complete");
    a.add_file("source/b", b"restart this file");
    b.add_file("destination/b", b"existing");
    let source = phone(&a, "source");
    let destination = phone(&b, "destination");
    success(copy(&source, &destination, &state, "skip"));
    assert_eq!(b.file("destination/b").as_deref(), Some(&b"existing"[..]));

    // This is the durable state left by a process dying during its second upload.
    use std::io::Write;
    let manifest = manifest(&state);
    let mut log = std::fs::File::options()
        .append(true)
        .open(journal(&state))
        .unwrap();
    writeln!(
        log,
        "{}",
        serde_json::json!({
            "generation": manifest["generation"], "event": "file", "index": 1, "state": "started"
        })
    )
    .unwrap();
    log.sync_all().unwrap();
    drop(log);
    b.add_file("destination/b", b"partial");
    a.take_requests();
    b.take_requests();
    success(copy(&source, &destination, &state, "fail"));
    assert_eq!(
        b.file("destination/b").as_deref(),
        Some(&b"restart this file"[..])
    );
    assert!(
        !a.take_requests()
            .iter()
            .any(|r| r.contains("directory") || r.ends_with("/source/a"))
    );
    assert!(
        !b.take_requests()
            .iter()
            .any(|r| r.ends_with("/destination/a"))
    );
}

#[test]
fn killed_process_resumes_with_completed_local_files_untouched() {
    use std::{
        process::Stdio,
        thread,
        time::{Duration, Instant},
    };

    let workspace = TempDir::new().unwrap();
    let state = workspace.path().join("state");
    let source = workspace.path().join("source");
    let destination = workspace.path().join("destination");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("a"), b"completed first").unwrap();
    let large_size = 128 * 1024 * 1024;
    std::fs::File::create(source.join("b"))
        .unwrap()
        .set_len(large_size)
        .unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_phonecp"))
        .arg("copy")
        .arg(&source)
        .arg(&destination)
        .args(["--non-interactive", "--on-conflict", "fail", "--state-dir"])
        .arg(&state)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut started = false;
    while Instant::now() < deadline {
        if state.is_dir() {
            let log = std::fs::read_dir(&state)
                .unwrap()
                .map(|e| e.unwrap().path())
                .find(|p| p.extension().is_some_and(|e| e == "jsonl"));
            if let Some(log) = log {
                let contents = std::fs::read_to_string(log).unwrap();
                started = contents
                    .lines()
                    .filter(|line| line.ends_with('}'))
                    .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
                    .any(|record| {
                        record["event"] == "file"
                            && record["index"] == 1
                            && record["state"] == "started"
                    });
                if started {
                    break;
                }
            }
        }
        if child.try_wait().unwrap().is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    if child.try_wait().unwrap().is_none() {
        child.kill().unwrap();
    }
    let output = child.wait_with_output().unwrap();
    assert!(
        started,
        "Never observed the second file start: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        !output.status.success(),
        "Transfer finished before interruption"
    );
    std::fs::write(source.join("a"), b"source changed").unwrap();
    std::fs::write(
        destination.join("a"),
        b"leave the completed destination alone",
    )
    .unwrap();

    success(copy(
        source.to_str().unwrap(),
        destination.to_str().unwrap(),
        &state,
        "fail",
    ));
    assert_eq!(
        std::fs::read(destination.join("a")).unwrap(),
        b"leave the completed destination alone"
    );
    assert_eq!(
        std::fs::metadata(destination.join("b")).unwrap().len(),
        large_size
    );
}

#[test]
fn session_lock_and_noninteractive_validation() {
    let workspace = TempDir::new().unwrap();
    let state = workspace.path().join("state");
    let source = workspace.path().join("source");
    let destination = workspace.path().join("destination");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("a"), b"a").unwrap();
    success(copy(
        source.to_str().unwrap(),
        destination.to_str().unwrap(),
        &state,
        "fail",
    ));
    let lock_path = std::fs::read_dir(&state)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|e| e == "lock"))
        .unwrap();
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .open(lock_path)
        .unwrap();
    lock.try_lock().unwrap();
    let output = copy(
        source.to_str().unwrap(),
        destination.to_str().unwrap(),
        &state,
        "fail",
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("already running"));
    drop(lock);

    let output = Command::new(env!("CARGO_BIN_EXE_phonecp"))
        .args(["copy", "--non-interactive"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("required"));
    let output = copy(
        source.to_str().unwrap(),
        source.join("nested").to_str().unwrap(),
        &state,
        "fail",
    );
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("overlap"));
}

#[cfg(unix)]
#[test]
fn symlinks_are_not_followed_in_source_or_destination() {
    use std::os::unix::fs::symlink;
    let workspace = TempDir::new().unwrap();
    let source = workspace.path().join("source");
    let destination = workspace.path().join("destination");
    let state = workspace.path().join("state");
    let outside = workspace.path().join("outside");
    std::fs::create_dir(&source).unwrap();
    std::fs::create_dir(&destination).unwrap();
    std::fs::write(&outside, b"untouched").unwrap();
    std::fs::write(source.join("a"), b"replacement").unwrap();
    symlink(&outside, destination.join("a")).unwrap();
    assert!(
        !copy(
            source.to_str().unwrap(),
            destination.to_str().unwrap(),
            &state,
            "replace"
        )
        .status
        .success()
    );
    assert_eq!(std::fs::read(&outside).unwrap(), b"untouched");
    symlink(&outside, source.join("link")).unwrap();
    let second = workspace.path().join("second");
    assert!(
        !copy(
            source.to_str().unwrap(),
            second.to_str().unwrap(),
            &state,
            "replace"
        )
        .status
        .success()
    );
}
