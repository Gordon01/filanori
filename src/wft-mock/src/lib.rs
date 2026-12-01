//! In-process simulator of the WiFi File Transfer server (app 4.1.2) for tests.
//!
//! [`Server`] keeps an in-memory storage and answers the HTTP API on a loopback
//! port, reproducing the behavior recorded from a phone: a mutating call answers
//! `200` even when it did nothing, an upload never replaces a file, a folder copy
//! is shallow, an upload cut off mid-body keeps the bytes that arrived, and deleting
//! moves items into a flat, visible trash.
//! `tests/transcript.rs` replays a recording of the phone against the simulator.
//!
//! ```
//! let server = wft_mock::Server::start();
//! server.add_file("Download/a.txt", b"hello");
//! assert_eq!(server.file("Download/a.txt").as_deref(), Some(&b"hello"[..]));
//! assert_eq!(server.file_names(), ["Download/a.txt"]);
//! ```

use std::{
    net::{SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

mod http;
mod routes;
mod tree;

use tree::{Tree, relative};

/// Absolute path of the storage root, the only storage the simulator has.
pub const ROOT: &str = "/storage/emulated/0";

/// Absolute path of the trash folder, which always exists.
pub const TRASH: &str = "/storage/emulated/0/.FileTransfer/.Trash";

/// Modification time, in milliseconds, of every simulated entry.
pub const MODIFIED: u64 = 1_700_000_000_000;

struct State {
    tree: Tree,
    requests: Vec<String>,
    ignore_range: bool,
    ignore_copy_move: bool,
    available_bytes: u64,
    failed_uploads: usize,
    failed_uploads_complete: bool,
    failed_upload_status: Option<u16>,
    failed_upload_checks: usize,
    upload_started: bool,
}

struct Shared {
    state: Mutex<State>,
    stopped: AtomicBool,
}

/// A running simulator; dropping it stops the listener.
///
/// Paths passed to and returned from its methods are relative to [`ROOT`].
pub struct Server {
    /// The loopback address the simulator listens on.
    pub address: SocketAddr,
    shared: Arc<Shared>,
    listener: Option<JoinHandle<()>>,
}

impl Server {
    /// Starts a simulator with an empty storage on an unused loopback port.
    pub fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("loopback port is free");
        let address = listener.local_addr().expect("listener has an address");
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                tree: Tree::new(),
                requests: Vec::new(),
                ignore_range: false,
                ignore_copy_move: false,
                available_bytes: 32 << 30,
                failed_uploads: 0,
                failed_uploads_complete: false,
                failed_upload_status: None,
                failed_upload_checks: 0,
                upload_started: false,
            }),
            stopped: AtomicBool::new(false),
        });
        let accepting = Arc::clone(&shared);
        let listener = thread::spawn(move || {
            for stream in listener.incoming() {
                if accepting.stopped.load(Ordering::Acquire) {
                    return;
                }
                let Ok(stream) = stream else { continue };
                let shared = Arc::clone(&accepting);
                thread::spawn(move || serve(stream, &shared));
            }
        });
        Self {
            address,
            shared,
            listener: Some(listener),
        }
    }

    /// Adds a folder and its missing parents.
    pub fn add_dir(&self, path: &str) {
        self.state().tree.add_dir(&absolute(path));
    }

    /// Adds a file and its missing parent folders.
    pub fn add_file(&self, path: &str, content: &[u8]) {
        self.state()
            .tree
            .add_file(&absolute(path), content.to_vec());
    }

    /// Removes a file and returns whether it existed.
    pub fn remove_file(&self, path: &str) -> bool {
        self.state().tree.files.remove(&absolute(path)).is_some()
    }

    /// Sets free space reported by storage details.
    pub fn set_available_bytes(&self, bytes: u64) {
        self.state().available_bytes = bytes;
    }

    /// Returns the content of a file.
    pub fn file(&self, path: &str) -> Option<Vec<u8>> {
        self.state().tree.files.get(&absolute(path)).cloned()
    }

    /// Returns whether a folder exists.
    pub fn has_dir(&self, path: &str) -> bool {
        self.state().tree.dirs.contains(&absolute(path))
    }

    /// Returns every file outside the trash, sorted.
    pub fn file_names(&self) -> Vec<String> {
        let inside_trash = format!("{TRASH}/");
        self.state()
            .tree
            .files
            .keys()
            .filter(|path| !path.starts_with(&inside_trash))
            .map(|path| relative(path).to_owned())
            .collect()
    }

    /// Returns the names of the items directly inside the trash, sorted.
    pub fn trash_names(&self) -> Vec<String> {
        self.state().tree.children(TRASH)
    }

    /// Returns `METHOD target` for each request since the last call, and clears the log.
    pub fn take_requests(&self) -> Vec<String> {
        std::mem::take(&mut self.state().requests)
    }

    /// Makes a range request answer `200` with the whole file, as a server that ignores `Range`.
    pub fn ignore_range(&self, ignore: bool) {
        self.state().ignore_range = ignore;
    }

    /// Makes copy and move answer `200` without doing anything.
    ///
    /// The phone is not known to do this; it exercises a client's defense against it.
    pub fn ignore_copy_move(&self, ignore: bool) {
        self.state().ignore_copy_move = ignore;
    }

    /// Drops upload responses after storing either a partial or complete body.
    pub fn fail_uploads(&self, count: usize, complete: bool) {
        let mut state = self.state();
        state.failed_uploads = count;
        state.failed_uploads_complete = complete;
        state.failed_upload_status = None;
    }

    /// Stores half of this many upload bodies and answers them with `status`.
    pub fn fail_uploads_with_status(&self, count: usize, status: u16) {
        let mut state = self.state();
        state.failed_uploads = count;
        state.failed_uploads_complete = false;
        state.failed_upload_status = Some(status);
    }

    /// Drops this many directory-check responses after an upload starts.
    pub fn fail_upload_checks(&self, count: usize) {
        let mut state = self.state();
        state.failed_upload_checks = count;
        state.upload_started = false;
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.shared
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shared.stopped.store(true, Ordering::Release);
        // Wakes the accepting thread so that it notices the flag.
        let _ = TcpStream::connect(self.address);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
    }
}

fn absolute(path: &str) -> String {
    format!("{ROOT}/{}", path.trim_matches('/'))
}

fn serve(mut stream: TcpStream, shared: &Shared) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let Some(mut request) = http::read_request(&mut stream) else {
        return;
    };
    let (response, drop_response) = {
        let mut state = shared.state.lock().unwrap_or_else(PoisonError::into_inner);
        let upload = request.method == "POST"
            && !request.target.starts_with("/api/")
            && request.target.ends_with('/');
        if upload {
            state.upload_started = true;
        }
        let fail_upload = upload && state.failed_uploads > 0;
        if fail_upload {
            state.failed_uploads -= 1;
            if !state.failed_uploads_complete {
                request.body.truncate(request.body.len() / 2);
                request.complete = false;
            }
        }
        let fail_check = state.upload_started
            && request.method == "GET"
            && request.target.starts_with("/api/directory/")
            && state.failed_upload_checks > 0;
        if fail_check {
            state.failed_upload_checks -= 1;
        }
        let response = routes::route(&request, &mut state);
        match state.failed_upload_status {
            Some(status) if fail_upload => (http::Response::text(status, "Server error"), false),
            _ => (response, fail_upload || fail_check),
        }
    };
    if drop_response {
        return;
    }
    // The client may have gone, as when it cancels a download.
    let _ = http::write_response(&mut stream, &response, request.method == "HEAD");
}
