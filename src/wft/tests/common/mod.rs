//! In-process fake of the WFT server that reproduces the quirks the client must handle.

#![allow(dead_code)]

use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard},
};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

pub const ROOT: &str = "/storage/emulated/0";

#[derive(Default)]
pub struct State {
    pub files: BTreeMap<String, Vec<u8>>,
    pub dirs: BTreeSet<String>,
    /// Absolute paths passed to `delete-files` that existed, in order.
    pub trashed: Vec<String>,
    pub empty_trash_calls: u32,
    /// `METHOD /raw/target` for every request except the setup ones.
    pub requests: Vec<String>,
    /// Answer `200` to copy and move without doing anything.
    pub ignore_copy_move: bool,
    /// Answer `200` to a range request with the whole file.
    pub ignore_range: bool,
}

#[derive(Clone)]
pub struct Server {
    pub address: SocketAddr,
    state: Arc<Mutex<State>>,
}

impl Server {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mut state = State::default();
        state.dirs.insert(ROOT.to_owned());
        let state = Arc::new(Mutex::new(state));
        let shared = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(handle(stream, Arc::clone(&shared)));
            }
        });
        Self { address, state }
    }

    pub fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap()
    }

    pub fn add_dir(&self, path: &str) {
        add_dir(&mut self.state(), &format!("{ROOT}/{path}"));
    }

    pub fn add_file(&self, path: &str, content: &[u8]) {
        let path = format!("{ROOT}/{path}");
        let mut state = self.state();
        add_parents(&mut state, &path);
        state.files.insert(path, content.to_vec());
    }

    pub fn file(&self, path: &str) -> Option<Vec<u8>> {
        self.state().files.get(&format!("{ROOT}/{path}")).cloned()
    }

    pub fn has_dir(&self, path: &str) -> bool {
        self.state().dirs.contains(&format!("{ROOT}/{path}"))
    }

    /// Returns every file path relative to the root.
    pub fn file_names(&self) -> Vec<String> {
        self.state()
            .files
            .keys()
            .map(|path| relative(path))
            .collect()
    }

    /// Returns the trashed paths relative to the root.
    pub fn trashed(&self) -> Vec<String> {
        self.state()
            .trashed
            .iter()
            .map(|path| relative(path))
            .collect()
    }

    pub fn requests(&self) -> Vec<String> {
        self.state().requests.clone()
    }
}

fn relative(path: &str) -> String {
    path.strip_prefix(&format!("{ROOT}/"))
        .unwrap_or(path)
        .to_owned()
}

struct Request {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct Response {
    status: u16,
    headers: Vec<(&'static str, String)>,
    body: Vec<u8>,
}

fn response(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Response {
    Response {
        status,
        headers: vec![("Content-Type", content_type.to_owned())],
        body: body.into(),
    }
}

fn text(status: u16, body: &str) -> Response {
    response(status, "text/plain; charset=UTF-8", body)
}

fn json(body: &str) -> Response {
    response(200, "application/json; charset=UTF-8", body)
}

async fn handle(mut stream: TcpStream, state: Arc<Mutex<State>>) {
    let Some(request) = read_request(&mut stream).await else {
        return;
    };
    let response = route(&request, &mut state.lock().unwrap());
    let mut head = format!(
        "HTTP/1.1 {} X\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        response.body.len(),
    );
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let _ = stream.write_all(head.as_bytes()).await;
    let _ = stream.write_all(&response.body).await;
    let _ = stream.shutdown().await;
}

async fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut buffer = Vec::new();
    let header_end = loop {
        if let Some(position) = find(&buffer, b"\r\n\r\n") {
            break position;
        }
        let mut chunk = [0; 4096];
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split(' ');
    let method = request_line.next()?.to_owned();
    let target = request_line.next()?.to_owned();
    let headers: BTreeMap<String, String> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();

    let length: usize = headers
        .get("content-length")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < length {
        let mut chunk = [0; 16384];
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            // The client gave up mid-body, as it does when a transfer is cancelled.
            return None;
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Some(Request {
        method,
        target,
        headers,
        body,
    })
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn percent_decode(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escaped = (bytes[index] == b'%')
            .then(|| segment.get(index + 1..index + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        if let Some(value) = escaped {
            decoded.push(value);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn route(request: &Request, state: &mut State) -> Response {
    let path = request.target.split('?').next().unwrap_or("");
    let parts: Vec<String> = path
        .trim_start_matches('/')
        .split('/')
        .map(percent_decode)
        .collect();
    let first = parts[0].as_str();
    let setup = first == "api"
        && matches!(
            parts.get(1).map(String::as_str),
            Some("ping" | "get-storage-details")
        );
    if !setup {
        state
            .requests
            .push(format!("{} {}", request.method, request.target));
    }

    if first == "api" {
        return api(request, &parts[1..], state);
    }
    // `/{enc}/`: mkdir and upload address one segment holding the absolute path.
    if parts.len() == 2 && parts[1].is_empty() && first.starts_with('/') {
        return match request.method.as_str() {
            "PATCH" => mkdir(first, state),
            "POST" => upload(first, request, state),
            _ => text(404, ""),
        };
    }
    download(&format!("/{}", parts.join("/")), request, state)
}

fn api(request: &Request, parts: &[String], state: &mut State) -> Response {
    let endpoint = parts[0].as_str();
    match (request.method.as_str(), endpoint) {
        ("GET", "ping") => text(200, "pong"),
        ("GET", "get-storage-details") => json(&format!(
            r#"[{{"path":"{ROOT}","size":1,"name":"Internal","totalBytes":100,"rootPath":"{ROOT}","availableBytes":50}}]"#
        )),
        ("GET", "get-app-info") => json(
            r#"{"version":"4.1.2","versionCode":40102,"isPro":false,"features":["browser-zip-download"]}"#,
        ),
        ("GET", "login-enabled") => json(r#"{"loginEnabled":false}"#),
        ("GET", "wifi-status") => json(
            r#"{"standard":"Wi-Fi 5 (802.11ac)","band":"5GHz","linkSpeedMbps":780,"isHotspot":false}"#,
        ),
        ("GET", "get-trash-paths") => json(
            r#"{"Root":"\/storage\/emulated\/0\/.FileTransfer\/.Trash","SDCard":"\/.FileTransfer\/.Trash"}"#,
        ),
        ("GET", "has-sd-card") => json("false"),
        ("GET", "has-sd-card-read-only") => json("false"),
        ("GET", "has-mounted-storage") => json("true"),
        ("GET", "has-mounted-root-folder") => json("true"),
        ("GET", "speed-test") => response(200, "application/octet-stream", vec![0; 1024]),
        ("GET", "directory") => directory(&format!("/{}", parts[1..].join("/")), state),
        ("POST", "delete-files") => delete_files(request, state),
        ("POST", "copy-files") => copy_or_move(request, state, false),
        ("POST", "move-files") => copy_or_move(request, state, true),
        ("POST", "empty-trash") => {
            state.empty_trash_calls += 1;
            text(200, "")
        }
        _ => text(404, ""),
    }
}

fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

fn base_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn add_parents(state: &mut State, path: &str) {
    let parent = parent(path);
    if !parent.is_empty() {
        add_dir(state, parent);
    }
}

fn add_dir(state: &mut State, path: &str) {
    add_parents(state, path);
    state.dirs.insert(path.to_owned());
}

fn directory(path: &str, state: &State) -> Response {
    let path = path.trim_end_matches('/');
    if !state.dirs.contains(path) {
        return json(&format!(r#"{{"error":"path: {path} is not a directory"}}"#));
    }
    let entry = |full: &str, size: usize| {
        let name = base_name(full);
        let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
        format!(
            r#"{{"name":{name:?},"size":{size},"path":{full:?},"modified":1700000000000,"extension":{extension:?}}}"#
        )
    };
    let directories: Vec<String> = state
        .dirs
        .iter()
        .filter(|full| parent(full) == path)
        .map(|full| entry(full, 0))
        .collect();
    let files: Vec<String> = state
        .files
        .iter()
        .filter(|(full, _)| parent(full) == path)
        .map(|(full, content)| entry(full, content.len()))
        .collect();
    if directories.is_empty() && files.is_empty() {
        return json("{}");
    }
    json(&format!(
        r#"{{"directories":[{}],"files":[{}]}}"#,
        directories.join(","),
        files.join(","),
    ))
}

fn mkdir(path: &str, state: &mut State) -> Response {
    let path = path.trim_end_matches('/');
    if state.dirs.contains(path) || state.files.contains_key(path) {
        text(409, "Folder already exists!")
    } else if !state.dirs.contains(parent(path)) {
        text(400, "Parent folder does not exist!")
    } else {
        state.dirs.insert(path.to_owned());
        text(201, "Folder created!")
    }
}

/// Appends `suffix` to the file stem the way the server names clashes.
fn with_suffix(path: &str, suffix: &str) -> String {
    let (parent, name) = path.rsplit_once('/').unwrap();
    match name.rsplit_once('.') {
        Some((stem, extension)) => format!("{parent}/{stem}{suffix}.{extension}"),
        None => format!("{parent}/{name}{suffix}"),
    }
}

fn upload(folder: &str, request: &Request, state: &mut State) -> Response {
    let Some(boundary) = request
        .headers
        .get("content-type")
        .and_then(|value| value.split("boundary=").nth(1))
    else {
        return text(400, "not multipart");
    };
    let delimiter = format!("--{boundary}");
    let body = String::from_utf8_lossy(&request.body).into_owned();
    for part in body.split(&delimiter).skip(1) {
        let Some((head, content)) = part.split_once("\r\n\r\n") else {
            continue;
        };
        let Some(filename) = head
            .split("filename=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
        else {
            continue;
        };
        let content = content.strip_suffix("\r\n").unwrap_or(content);
        let original = format!("{}/{filename}", folder.trim_end_matches('/'));
        let mut target = original.clone();
        let mut attempt = 0;
        while state.files.contains_key(&target) {
            attempt += 1;
            target = with_suffix(&original, &format!("_{attempt}"));
        }
        add_parents(state, &target);
        state.files.insert(target, content.as_bytes().to_vec());
    }
    text(200, " is uploaded to 'uploads/x'")
}

fn file_paths(request: &Request) -> Option<(Vec<String>, Option<String>)> {
    let value: serde_json::Value = serde_json::from_slice(&request.body).ok()?;
    let paths = value["filePaths"]
        .as_array()?
        .iter()
        .filter_map(|path| path.as_str().map(str::to_owned))
        .collect();
    let destination = value["destinationPath"].as_str().map(str::to_owned);
    Some((paths, destination))
}

fn delete_files(request: &Request, state: &mut State) -> Response {
    let Some((paths, _)) = file_paths(request) else {
        return text(415, "");
    };
    for path in paths {
        let prefix = format!("{path}/");
        let existed = state.files.remove(&path).is_some() || state.dirs.remove(&path);
        state.files.retain(|file, _| !file.starts_with(&prefix));
        state.dirs.retain(|dir| !dir.starts_with(&prefix));
        if existed {
            state.trashed.push(path);
        }
    }
    text(200, "")
}

fn copy_or_move(request: &Request, state: &mut State, is_move: bool) -> Response {
    let Some((paths, Some(destination))) = file_paths(request) else {
        return text(415, "");
    };
    if state.ignore_copy_move {
        return text(200, "");
    }
    add_dir(state, &destination);
    for source in paths {
        let original = format!("{destination}/{}", base_name(&source));
        if let Some(content) = state.files.get(&source).cloned() {
            let extensionless = !base_name(&original).contains('.');
            let mut target = original.clone();
            let mut attempt = 0;
            while state.files.contains_key(&target) {
                attempt += 1;
                target = with_suffix(&original, &format!("_copy_{attempt}"));
                if extensionless {
                    target.push('.');
                }
            }
            state.files.insert(target, content);
            if is_move {
                state.files.remove(&source);
            }
        } else if state.dirs.contains(&source) {
            // A folder is shallow: only an empty folder appears, and a move keeps the source.
            state.dirs.insert(original);
        }
    }
    text(200, "")
}

fn download(path: &str, request: &Request, state: &State) -> Response {
    let Some(content) = state.files.get(path) else {
        return text(404, "");
    };
    let range = request
        .headers
        .get("range")
        .and_then(|value| value.strip_prefix("bytes="))
        .and_then(|value| value.strip_suffix('-'))
        .and_then(|value| value.parse::<usize>().ok());
    match range {
        Some(start) if !state.ignore_range => {
            if start >= content.len() {
                return Response {
                    status: 416,
                    headers: vec![("Content-Range", format!("bytes */{}", content.len()))],
                    body: Vec::new(),
                };
            }
            Response {
                status: 206,
                headers: vec![(
                    "Content-Range",
                    format!("bytes {start}-{}/{}", content.len() - 1, content.len()),
                )],
                body: content[start..].to_vec(),
            }
        }
        _ => Response {
            status: 200,
            headers: Vec::new(),
            body: content.clone(),
        },
    }
}
