//! Minimal HTTP/1.1 framing: one request per connection, `Connection: close`.

use std::{
    collections::BTreeMap,
    io::{self, Read, Write},
};

pub(crate) struct Request {
    pub method: String,
    pub target: String,
    /// Header names are lowercased.
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    /// False when the client hung up before sending the whole body.
    pub complete: bool,
}

pub(crate) struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    pub fn with_body(status: u16, content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: vec![("Content-Type", content_type.to_owned())],
            body: body.into(),
        }
    }

    pub fn text(status: u16, body: &str) -> Self {
        Self::with_body(status, "text/plain; charset=UTF-8", body)
    }

    pub fn json(body: &serde_json::Value) -> Self {
        Self::with_body(200, "application/json; charset=UTF-8", body.to_string())
    }
}

/// Reads one request, or returns `None` when the client hangs up before the headers end.
///
/// A client that cancels an upload closes the connection mid-body; the request is then
/// incomplete.
pub(crate) fn read_request(stream: &mut impl Read) -> Option<Request> {
    let mut buffer = Vec::new();
    let head_end = loop {
        if let Some(position) = find(&buffer, b"\r\n\r\n") {
            break position;
        }
        let mut chunk = [0; 4096];
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    };
    let head = String::from_utf8_lossy(&buffer[..head_end]).into_owned();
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
    let mut body = buffer.split_off(head_end + 4);
    while body.len() < length {
        let mut chunk = [0; 16 * 1024];
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => body.extend_from_slice(&chunk[..read]),
        }
    }
    Some(Request {
        method,
        target,
        headers,
        complete: body.len() >= length,
        body,
    })
}

/// Writes `response`, leaving out the body for a `HEAD` request.
pub(crate) fn write_response(
    stream: &mut impl Write,
    response: &Response,
    head_only: bool,
) -> io::Result<()> {
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        response.status,
        reason(response.status),
        response.body.len(),
    );
    for (name, value) in &response.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    if !head_only {
        stream.write_all(&response.body)?;
    }
    stream.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        206 => "Partial Content",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

pub(crate) fn percent_decode(segment: &str) -> String {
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

/// Returns the `(filename, content)` of every file part of a `multipart/form-data` body.
///
/// In an incomplete body, the last part holds whatever arrived.
pub(crate) fn multipart_files(request: &Request) -> Option<Vec<(String, Vec<u8>)>> {
    let content_type = request.headers.get("content-type")?;
    let boundary = content_type
        .split("boundary=")
        .nth(1)?
        .trim_matches('"')
        .to_owned();
    let delimiter = format!("--{boundary}").into_bytes();
    let separator = [b"\r\n".as_slice(), &delimiter].concat();
    let body = &request.body;

    let mut files = Vec::new();
    let mut cursor = find(body, &delimiter)? + delimiter.len();
    // Every delimiter is followed by CRLF and a part, except the closing one, which ends in `--`.
    while body[cursor..].starts_with(b"\r\n") {
        let start = cursor + 2;
        let end = match find(&body[start..], &separator) {
            Some(end) => start + end,
            None if !request.complete => body.len(),
            None => return None,
        };
        let part = &body[start..end];
        cursor = (end + separator.len()).min(body.len());

        let split = find(part, b"\r\n\r\n")?;
        let head = String::from_utf8_lossy(&part[..split]);
        let filename = head
            .split("filename=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next());
        if let Some(filename) = filename {
            files.push((filename.to_owned(), part[split + 4..].to_vec()));
        }
    }
    Some(files)
}
