//! Checks the simulator against a recording of WiFi File Transfer 4.1.2 on a phone.
//!
//! `simulator_matches_the_recording` runs [`script`] against the simulator and compares
//! every request and normalized response with `fixtures/phone-4.1.2.json`.
//! To record the phone again after changing the script:
//!
//! `WFT_ADDR=192.168.1.8:1234 cargo test -p wft-mock --test transcript -- --ignored`
//!
//! The recorder only touches [`SCRATCH`] and trash items named with [`PREFIX`], refuses to
//! start when either exists, and lists no other folder. Trash listings keep only those items.

use std::{collections::BTreeMap, fs, net::SocketAddr};

use reqwest::{
    Client, Method,
    multipart::{Form, Part},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wft_mock::{ROOT, Server, TRASH};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/phone-4.1.2.json");
/// Every item that reaches the trash is named with this prefix.
const PREFIX: &str = "wftr-";
const SCRATCH: &str = "/storage/emulated/0/Download/wftr-scratch";

#[derive(Debug, Deserialize, Serialize)]
struct Recording {
    device: String,
    steps: Vec<Step>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct Step {
    request: Request,
    response: Response,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct Request {
    method: String,
    target: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    range: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    body: Option<Body>,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Body {
    Json { value: Value },
    Raw { content_type: String, text: String },
    Multipart { filename: String, content: String },
}

/// The status, the headers that matter to a client, and the normalized body.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct Response {
    status: u16,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    headers: BTreeMap<String, String>,
    body: Value,
}

fn request(method: &str, target: impl Into<String>) -> Request {
    Request {
        method: method.to_owned(),
        target: target.into(),
        range: None,
        body: None,
    }
}

fn encode(segment: &str) -> String {
    segment
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                char::from(byte).to_string()
            }
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// Encodes each segment of an absolute path, keeping the slashes.
fn path_target(path: &str) -> String {
    path.split('/').map(encode).collect::<Vec<_>>().join("/")
}

fn get(path: &str) -> Request {
    request("GET", path_target(path))
}

fn get_range(path: &str, range: &str) -> Request {
    Request {
        range: Some(range.to_owned()),
        ..get(path)
    }
}

fn list(path: &str) -> Request {
    request("GET", format!("/api/directory{}", path_target(path)))
}

/// A folder is addressed as one segment holding its absolute path.
fn folder_target(path: &str) -> String {
    format!("/{}/", encode(path))
}

fn mkdir(path: &str) -> Request {
    request("PATCH", folder_target(path))
}

fn upload(folder: &str, filename: &str, content: &str) -> Request {
    Request {
        body: Some(Body::Multipart {
            filename: filename.to_owned(),
            content: content.to_owned(),
        }),
        ..request("POST", folder_target(folder))
    }
}

fn post_json(endpoint: &str, value: Value) -> Request {
    Request {
        body: Some(Body::Json { value }),
        ..request("POST", format!("/api/{endpoint}"))
    }
}

fn paths(endpoint: &str, paths: &[&str], destination: Option<&str>) -> Request {
    let mut body = json!({"filePaths": paths});
    if let Some(destination) = destination {
        body["destinationPath"] = destination.into();
    }
    post_json(endpoint, body)
}

/// Everything the simulator promises, in an order that builds on earlier steps.
fn script() -> Vec<Request> {
    let s = |name: &str| format!("{SCRATCH}/{name}");
    let trash = |name: &str| format!("{TRASH}/{name}");
    let mut steps = Vec::new();

    for endpoint in [
        "ping",
        "get-app-info",
        "login-enabled",
        "wifi-status",
        "get-trash-paths",
        "has-sd-card",
        "has-sd-card-read-only",
        "has-mounted-storage",
        "has-mounted-root-folder",
        "get-platform-info",
        "check-manage-storage-permission",
        "get-android-version",
        "get-storage-details",
        "copy-files",
        "no-such-endpoint",
    ] {
        steps.push(request("GET", format!("/api/{endpoint}")));
    }

    steps.extend([
        request("GET", "/api/directory"),
        request("GET", "/api/directory/"),
        list(SCRATCH),
        list(TRASH),
    ]);

    // Folders.
    steps.extend([
        mkdir(SCRATCH),
        list(SCRATCH),
        request("GET", format!("{}/", list(SCRATCH).target)),
        mkdir(SCRATCH),
        mkdir(&s("missing/child")),
        mkdir(&s("папка ✓")),
    ]);

    // Uploads: clashes are renamed, subfolders and the target folder are created.
    let (a, a_1, noext, sub) = (
        format!("{PREFIX}a.txt"),
        format!("{PREFIX}a_1.txt"),
        format!("{PREFIX}noext"),
        format!("{PREFIX}sub"),
    );
    steps.extend([
        upload(SCRATCH, &a, "hello"),
        upload(SCRATCH, &a, "again"),
        upload(SCRATCH, "файл ✓.txt", "uni"),
        upload(SCRATCH, &noext, "x"),
        upload(SCRATCH, &noext, "y"),
        upload(SCRATCH, &format!("{sub}/deep/c.txt"), "c"),
        upload(&s("auto"), "n.txt", "n"),
        Request {
            body: Some(Body::Raw {
                content_type: "text/plain".to_owned(),
                text: "not multipart".to_owned(),
            }),
            ..request("POST", folder_target(SCRATCH))
        },
        list(SCRATCH),
        list(&s(&format!("{sub}/deep"))),
        list(&s("auto")),
    ]);

    // Downloads.
    steps.extend([
        get(&s(&a)),
        get(&s(&a_1)),
        get_range(&s(&a), "bytes=2-"),
        get_range(&s(&a), "bytes=5-"),
        get(&s("missing.txt")),
        get(&s(&sub)),
    ]);

    // Copy and move: files are complete, folders are shallow, clashes are renamed.
    let dst = |name: &str| s(&format!("dst/{name}"));
    steps.extend([
        paths("copy-files", &[&s(&a), &s(&noext)], Some(&s("dst"))),
        paths("copy-files", &[&s(&a), &s(&noext)], Some(&s("dst"))),
        paths("copy-files", &[&s(&sub)], Some(&s("dst"))),
        list(&s("dst")),
        list(&dst(&sub)),
        paths("copy-files", &[&s("missing")], Some(&s("dst"))),
        post_json("copy-files", json!({})),
        Request {
            body: Some(Body::Raw {
                content_type: "application/json".to_owned(),
                text: "not json".to_owned(),
            }),
            ..request("POST", "/api/move-files")
        },
        paths("move-files", &[&s(&a_1)], Some(&s("moved"))),
        paths("move-files", &[&s(&sub)], Some(&s("moved"))),
        list(SCRATCH),
        list(&s("moved")),
        list(&s(&format!("moved/{sub}/deep"))),
        list(&s(&sub)),
    ]);

    // Delete: items go flat into the trash, folders with their contents.
    steps.extend([
        paths("delete-files", &[&dst(&a), &s("missing")], None),
        paths("delete-files", &[&s(&a)], None),
        paths("delete-files", &[&s(&noext), &dst(&noext)], None),
        paths("delete-files", &[&s(&format!("moved/{sub}"))], None),
        list(TRASH),
        list(&trash(&format!("{sub}/deep"))),
    ]);

    // Permanent delete only works inside the trash.
    steps.extend([
        paths(
            "delete-permanently",
            &[&dst(&format!("{noext}_copy_1."))],
            None,
        ),
        list(&s("dst")),
        paths("delete-permanently", &[&trash(&a), &trash(&sub)], None),
        list(TRASH),
    ]);

    // Clean up.
    steps.extend([
        paths("delete-files", &[SCRATCH], None),
        list(TRASH),
        paths(
            "delete-permanently",
            &[
                &trash(&format!("{PREFIX}a_copy_1.txt")),
                &trash(&noext),
                &trash(&format!("{noext}_copy_1")),
                &trash(&format!("{noext}_copy_1.")),
                &trash(SCRATCH.rsplit('/').next().unwrap()),
            ],
            None,
        ),
        list(SCRATCH),
        list(TRASH),
    ]);
    steps
}

/// Sorts what the phone leaves unordered and drops what differs between phones.
fn normalize(body: &mut Value) {
    if let Some(speed) = body.get_mut("linkSpeedMbps") {
        *speed = 0.into();
    }
    if let Some(groups) = body.as_array_mut() {
        for group in groups {
            for key in ["size", "totalBytes", "availableBytes"] {
                group[key] = 0.into();
            }
        }
    }
    for (kind, is_directory) in [("directories", true), ("files", false)] {
        if let Some(entries) = body.get_mut(kind).and_then(Value::as_array_mut) {
            entries.sort_by_key(|entry| entry["name"].as_str().unwrap_or_default().to_owned());
            for entry in entries {
                entry["modified"] = 0.into();
                if is_directory {
                    entry["size"] = 0.into();
                }
            }
        }
    }
}

/// Drops trash items this script did not create, as the phone omits empty arrays.
fn keep_own_trash(body: &mut Value) {
    let Some(listing) = body.as_object_mut() else {
        return;
    };
    for kind in ["directories", "files"] {
        if let Some(entries) = listing.get_mut(kind).and_then(Value::as_array_mut) {
            entries.retain(|entry| {
                entry["name"]
                    .as_str()
                    .is_some_and(|name| name.starts_with(PREFIX))
            });
            if entries.is_empty() {
                listing.remove(kind);
            }
        }
    }
}

async fn send(client: &Client, address: SocketAddr, request: &Request) -> Result<Response, String> {
    let method =
        Method::from_bytes(request.method.as_bytes()).map_err(|error| error.to_string())?;
    let mut builder = client.request(method, format!("http://{address}{}", request.target));
    if let Some(range) = &request.range {
        builder = builder.header("range", range);
    }
    builder = match &request.body {
        None => builder,
        Some(Body::Json { value }) => builder
            .header("content-type", "application/json")
            .body(value.to_string()),
        Some(Body::Raw { content_type, text }) => builder
            .header("content-type", content_type)
            .body(text.clone()),
        Some(Body::Multipart { filename, content }) => {
            let part = Part::bytes(content.clone().into_bytes())
                .file_name(filename.clone())
                .mime_str("application/octet-stream")
                .map_err(|error| error.to_string())?;
            // As the client does, so that the name stays raw UTF-8.
            builder.multipart(Form::new().part("file", part).percent_encode_noop())
        }
    };
    let reply = builder.send().await.map_err(|error| error.to_string())?;

    let status = reply.status().as_u16();
    let headers: BTreeMap<String, String> = ["content-type", "content-range"]
        .into_iter()
        .filter_map(|name| {
            let value = reply.headers().get(name)?;
            Some((name.to_owned(), value.to_str().ok()?.to_owned()))
        })
        .collect();
    let text = reply.text().await.map_err(|error| error.to_string())?;
    let is_json = headers
        .get("content-type")
        .is_some_and(|value| value.starts_with("application/json"));
    let mut body = match serde_json::from_str(&text) {
        Ok(json) if is_json => json,
        _ => Value::String(text),
    };
    normalize(&mut body);
    if request.target == list(TRASH).target {
        keep_own_trash(&mut body);
    }
    Ok(Response {
        status,
        headers,
        body,
    })
}

async fn run(address: SocketAddr, script: Vec<Request>) -> Result<Vec<Step>, String> {
    let client = Client::new();
    let mut steps = Vec::new();
    for request in script {
        let response = send(&client, address, &request)
            .await
            .map_err(|error| format!("{} {}: {error}", request.method, request.target))?;
        steps.push(Step { request, response });
    }
    Ok(steps)
}

#[tokio::test]
async fn simulator_matches_the_recording() {
    let server = Server::start();
    server.add_dir("Download");
    let steps = run(server.address, script()).await.unwrap();

    let recording: Recording = serde_json::from_str(&fs::read_to_string(FIXTURE).unwrap()).unwrap();
    assert_eq!(steps.len(), recording.steps.len(), "record the phone again");
    let mismatches: Vec<String> = steps
        .iter()
        .zip(&recording.steps)
        .enumerate()
        .filter(|(_, (actual, recorded))| actual != recorded)
        .map(|(index, (actual, recorded))| {
            format!(
                "step {index}: {} {}\n  simulator: {}\n  phone:     {}",
                recorded.request.method,
                recorded.request.target,
                serde_json::to_string(&actual.response).unwrap(),
                serde_json::to_string(&recorded.response).unwrap(),
            )
        })
        .collect();
    assert!(mismatches.is_empty(), "{}", mismatches.join("\n"));
    assert!(server.trash_names().is_empty());
}

#[tokio::test]
#[ignore = "needs a phone: set WFT_ADDR"]
async fn record_the_phone() {
    let address: SocketAddr = std::env::var("WFT_ADDR")
        .expect("WFT_ADDR")
        .parse()
        .unwrap();
    let client = Client::new();

    let scratch = send(&client, address, &list(SCRATCH)).await.unwrap();
    assert!(
        scratch.body["error"].is_string(),
        "{SCRATCH} already exists"
    );
    let trash = send(&client, address, &list(TRASH)).await.unwrap();
    assert_eq!(trash.body, json!({}), "the trash holds {PREFIX}* items");

    let result = run(address, script()).await;
    // Whatever happened, leave the phone as it was found.
    let _ = send(&client, address, &paths("delete-files", &[SCRATCH], None)).await;
    let trash = send(&client, address, &list(TRASH)).await.unwrap();
    let own: Vec<&str> = ["directories", "files"]
        .iter()
        .filter_map(|kind| trash.body[kind].as_array())
        .flatten()
        .filter_map(|entry| entry["path"].as_str())
        .collect();
    if !own.is_empty() {
        let _ = send(&client, address, &paths("delete-permanently", &own, None)).await;
    }
    let steps = result.unwrap();

    let recording = Recording {
        device: format!("WiFi File Transfer 4.1.2, Android 13, root {ROOT}"),
        steps,
    };
    let text = serde_json::to_string_pretty(&recording).unwrap();
    fs::write(FIXTURE, text + "\n").unwrap();
}
