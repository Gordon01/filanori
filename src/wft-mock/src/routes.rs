//! Request routing and the behavior of each endpoint.

use serde_json::{Value, json};

use crate::{
    MODIFIED, State, TRASH,
    http::{Request, Response, multipart_files, percent_decode},
    tree::{Tree, base_name, parent},
};

pub(crate) fn route(request: &Request, state: &mut State) -> Response {
    state
        .requests
        .push(format!("{} {}", request.method, request.target));
    let path = request.target.split('?').next().unwrap_or("");
    let segments: Vec<String> = path
        .trim_start_matches('/')
        .split('/')
        .map(percent_decode)
        .collect();
    let method = request.method.as_str();

    if segments[0] == "api" {
        return api(method, &segments[1..], request, state);
    }
    // `/{enc}/`: mkdir and upload address one segment holding the absolute path.
    if segments.len() == 2 && segments[1].is_empty() && segments[0].starts_with('/') {
        return match method {
            "PATCH" => mkdir(&segments[0], &mut state.tree),
            "POST" => upload(&segments[0], request, &mut state.tree),
            _ => Response::empty(404),
        };
    }
    match method {
        "GET" | "HEAD" => download(&format!("/{}", segments.join("/")), request, state),
        _ => Response::empty(404),
    }
}

fn api(method: &str, parts: &[String], request: &Request, state: &mut State) -> Response {
    if !request.complete {
        return Response::empty(400);
    }
    let Some(endpoint) = parts.first().map(String::as_str) else {
        return Response::empty(404);
    };
    match (method, endpoint) {
        ("GET", "ping") => Response::text(200, "pong"),
        ("GET", "speed-test") => {
            Response::with_body(200, "application/octet-stream", vec![0; 5 << 20])
        }
        ("GET", "directory") => directory(&parts[1..], &state.tree),
        ("GET", "get-storage-details") => Response::json(&storage_details(state.available_bytes)),
        ("GET", _) => {
            info(endpoint).map_or_else(|| Response::empty(404), |body| Response::json(&body))
        }
        ("POST", "delete-files") => with_paths(request, |paths, _| state.tree.trash(&paths)),
        ("POST", "delete-permanently") => with_paths(request, |paths, _| state.tree.purge(&paths)),
        ("POST", "copy-files") | ("POST", "move-files") => {
            let (ignore, tree) = (state.ignore_copy_move, &mut state.tree);
            with_paths(request, |paths, destination| {
                if let (false, Some(destination)) = (ignore, destination) {
                    tree.transfer(&paths, &destination, endpoint == "move-files");
                }
            })
        }
        ("POST", "empty-trash") => {
            state.tree.empty_trash();
            Response::empty(200)
        }
        _ => Response::empty(404),
    }
}

/// Static answers, recorded from app 4.1.2 on a phone without an SD card.
fn info(endpoint: &str) -> Option<Value> {
    Some(match endpoint {
        "get-app-info" => json!({
            "version": "4.1.2",
            "versionCode": 40102,
            "isPro": false,
            "features": ["browser-zip-download"],
        }),
        "login-enabled" => json!({"loginEnabled": false}),
        "wifi-status" => json!({
            "standard": "Wi-Fi 5 (802.11ac)",
            "band": "5GHz",
            "linkSpeedMbps": 780,
            "isHotspot": false,
        }),
        "get-trash-paths" => json!({"Root": TRASH, "SDCard": "/.FileTransfer/.Trash"}),
        "has-sd-card" | "has-sd-card-read-only" => json!(false),
        "has-mounted-storage" | "has-mounted-root-folder" => json!(false),
        "get-platform-info" => json!({"platform": "android"}),
        "check-manage-storage-permission" => json!({"isExternalStorageManager": true}),
        "get-android-version" => json!({"SDK_INT": 33, "RELEASE": "13"}),
        _ => return None,
    })
}

fn storage_details(available_bytes: u64) -> Value {
    let groups = [
        "DCIM",
        "Pictures",
        "Movies",
        "Music",
        "Download",
        "Documents",
    ];
    groups
        .iter()
        .zip(1u64..)
        .map(|(name, size)| {
            json!({
                "path": format!("{}/{name}", crate::ROOT),
                "size": size << 20,
                "name": name,
                "totalBytes": 128u64 << 30,
                "rootPath": crate::ROOT,
                "availableBytes": available_bytes,
            })
        })
        .collect()
}

fn directory(rest: &[String], tree: &Tree) -> Response {
    let path = match rest {
        [] => return Response::empty(404),
        [only] if only.is_empty() => "/".to_owned(),
        [.., last] if last.is_empty() => return Response::empty(404),
        _ => format!("/{}", rest.join("/")),
    };
    if !tree.dirs.contains(&path) {
        return Response::json(&json!({"error": format!("path: {path} is not a directory")}));
    }
    let entry = |full: &str, size: usize| {
        let name = base_name(full);
        json!({
            "name": name,
            "size": size,
            "path": full,
            "modified": MODIFIED,
            "extension": name.rsplit_once('.').map_or("", |(_, extension)| extension),
        })
    };
    let directories: Vec<Value> = tree
        .dirs
        .iter()
        .filter(|full| parent(full) == path)
        .map(|full| entry(full, 4096))
        .collect();
    let files: Vec<Value> = tree
        .files
        .iter()
        .filter(|(full, _)| parent(full) == path)
        .map(|(full, content)| entry(full, content.len()))
        .collect();
    // Empty arrays are omitted, so an empty folder is `{}`.
    let mut listing = serde_json::Map::new();
    if !directories.is_empty() {
        listing.insert("directories".into(), directories.into());
    }
    if !files.is_empty() {
        listing.insert("files".into(), files.into());
    }
    Response::json(&Value::Object(listing))
}

fn mkdir(path: &str, tree: &mut Tree) -> Response {
    let path = path.trim_end_matches('/');
    if tree.exists(path) {
        Response::text(409, "Folder already exists!")
    } else if !tree.dirs.contains(parent(path)) {
        Response::text(400, "Parent folder does not exist!")
    } else {
        tree.dirs.insert(path.to_owned());
        Response::text(201, "Folder created!")
    }
}

fn upload(folder: &str, request: &Request, tree: &mut Tree) -> Response {
    let content_type = request
        .headers
        .get("content-type")
        .map_or("", String::as_str);
    if !content_type.starts_with("multipart/") {
        return Response::text(
            400,
            &format!(
                "Upload interrupted: Failed to parse multipart: \
                 Content-Type should be multipart/* but it is {content_type}"
            ),
        );
    }
    let Some(files) = multipart_files(request).filter(|files| !files.is_empty()) else {
        return Response::empty(400);
    };
    let mut reply = String::new();
    for (filename, content) in files {
        // The name may hold subfolders, which the server creates.
        let name = filename
            .split('/')
            .filter(|part| !matches!(*part, "" | "." | ".."))
            .collect::<Vec<_>>()
            .join("/");
        tree.store(folder, &name, content);
        reply = format!(" is uploaded to 'uploads/{filename}'");
    }
    Response::text(200, &reply)
}

/// Runs `apply` with the `filePaths` and `destinationPath` of a JSON body, and answers `200`.
fn with_paths(request: &Request, apply: impl FnOnce(Vec<String>, Option<String>)) -> Response {
    let content_type = request
        .headers
        .get("content-type")
        .map_or("", String::as_str);
    if !content_type.starts_with("application/json") {
        return Response::empty(415);
    }
    // The server parses with Gson and reports its exception.
    let Ok(body @ Value::Object(_)) = serde_json::from_slice::<Value>(&request.body) else {
        return Response::text(
            500,
            "java.lang.IllegalStateException: \
             Expected BEGIN_OBJECT but was STRING at line 1 column 1 path $",
        );
    };
    let paths = body["filePaths"]
        .as_array()
        .map(|paths| {
            paths
                .iter()
                .filter_map(|path| path.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    apply(paths, body["destinationPath"].as_str().map(str::to_owned));
    Response::empty(200)
}

fn download(path: &str, request: &Request, state: &State) -> Response {
    let Some(content) = state.tree.files.get(path) else {
        return Response::empty(404);
    };
    let start = request
        .headers
        .get("range")
        .and_then(|value| value.strip_prefix("bytes="))
        .and_then(|value| value.strip_suffix('-'))
        .and_then(|value| value.parse::<usize>().ok());
    let mut response = Response::empty(200);
    match start {
        Some(start) if !state.ignore_range => {
            let length = content.len();
            if start >= length {
                response.status = 416;
                response.headers = vec![("Content-Range", format!("bytes */{length}"))];
            } else {
                response.status = 206;
                response.headers = vec![(
                    "Content-Range",
                    format!("bytes {start}-{}/{length}", length - 1),
                )];
                response.body = content[start..].to_vec();
            }
        }
        _ => response.body = content.clone(),
    }
    response
}
