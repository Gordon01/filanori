# WiFi File Transfer protocol specification

## Context and scope

This specification describes how the WiFi File Transfer Android app announces
itself on the local network and serves files over HTTP, and how the `wft`
client uses that protocol. The app publishes no protocol documentation.

Requirements marked **(observed)** record server behavior seen from WiFi File
Transfer 4.1.2 on Android 13 (SDK 33) on 2026-11-29; see the
[observation record](#observation-record). Other app versions may differ.
Requirements marked **(client)** describe the `wft` crate and cite its source.

The scope covers service discovery, the HTTP transport, the read-only API
endpoints, and file downloads. The browser UI served at `/` and `/app/`, and
any write operations, are out of scope.

`{path}` denotes an absolute storage path such as `/storage/emulated/0/DCIM`.
Addresses in examples use documentation ranges.

## User scenarios and acceptance

### S1. Discover a server

Given a running app advertising `http:android`, when a client browses
`_http._tcp` services, then the instance resolves to a host on port `1234`
with A and AAAA records, and the server answers `GET /api/ping` with `pong`.
**FR-001, FR-008**

Given a stale advertisement whose server has stopped, when the client verifies
candidates, then the stale candidate fails its ping within the verification
budget and is omitted while live servers are still returned. **FR-001 through
FR-004**

Given one server reachable over IPv4 and IPv6, when every address answers,
then discovery returns one result for that name, with its IPv4 address.
**FR-004**

### S2. Connect and select storage

Given a reachable server, when the client connects, then it pings the server,
fetches storage details, groups the entries by `rootPath`, and selects the root
with the greatest `totalBytes`. An empty storage list is an error.
**FR-009, FR-011, FR-012**

### S3. Browse a directory

Given the selected root `/storage/emulated/0` and the relative path
`DCIM/Camera`, when the client lists it, then it requests
`GET /api/directory/storage/emulated/0/DCIM/Camera` and accepts a response that
omits `directories` or `files`. **FR-006, FR-013, FR-015**

Given a path that is missing or names a file, when it is listed, then the
server answers `200 OK` with an `{"error": string}` body and the client reports
an API error. **FR-013, FR-018, FR-019**

Given a directory named `Электр.Дом`, when it is listed through its
percent-encoded UTF-8 segment, then the server lists that directory, and its
entry in the parent listing has the extension `Дом`. **FR-006, FR-014**

### S4. Download a file

Given a file entry from a listing, when the client downloads its `path`, then
`GET {path}` returns `Content-Length` equal to the entry's `size` and
`Last-Modified` equal to its `modified` time truncated to whole seconds.
**FR-014, FR-016, FR-017**

Given a non-empty file and the header `Range: bytes=0-3`, when it is requested,
then the server answers `206 Partial Content` with `Content-Range`. A missing
file or a directory path yields `404` with an empty body. **FR-016**

## Functional requirements

### Discovery

**FR-001 - Service advertisement (observed).** The app advertises a DNS-SD
service of type `_http._tcp.local.` whose instance name is `http:` followed by
a server name, such as `http:android` or `http:filetransfer56`. Its SRV record
targets a host such as `Android_XXXXXXXX.local.` on port `1234`, and its TXT
record contains `isPro=false` and `platform=android`. The host has an A record
and AAAA records with link-local, unique-local, and global addresses; the
address records have a TTL of 120 seconds. Browsers may still list an instance
after its server stops; `http:filetransfer56` stayed listed while its last
address refused to answer. ([observation], [mDNS][rfc6762],
[DNS-SD][rfc6763])

**FR-002 - Candidate selection (client).** `discover` browses
`_http._tcp.local.` and accepts a resolved instance only if its name starts
with `http:`, compared case-insensitively, and the trimmed remainder is
non-empty, is not `.` or `..`, and contains no `/`, `\`, or control
characters. It drops unspecified, multicast, and IPv6 link-local addresses,
which cannot be dialed without an interface scope, pairs each remaining
address with the SRV port, and keeps at most 8 distinct socket addresses. The
first name resolved for an address wins. ([discovery])

**FR-003 - Discovery timing (client).** For a timeout `t`, the verification
budget is `min(500 ms, t / 2)`. Discovery browses until `t` minus that budget
has elapsed, then stops the mDNS daemon and waits up to one second for its
confirmation; this wait is not counted against `t`. Failure to start the
daemon, browse, or receive events is an error. A shutdown failure is only
logged. ([discovery])

**FR-004 - Verification and results (client).** Discovery pings all
candidates concurrently under FR-009, with the verification budget as the
request timeout, and drops candidates that fail. It keeps the lowest address
for each name in `SocketAddr` order, which places IPv4 before IPv6, and
returns the servers sorted by name. ([discovery])

### HTTP transport

**FR-005 - Transport (observed).** The server speaks HTTP/1.1 without TLS on
TCP port `1234` and sends `Server: Unknown/0.0`. API endpoints answer `GET`
and need no custom request headers; `POST /api/ping` returns `404`. Unknown
paths return `404 Not Found` with an empty body. API responses, including
error bodies, carry these headers:
`Cache-Control: no-cache, no-store, must-revalidate, max-age=0`,
`Pragma: no-cache`, and `Expires: 0`. JSON responses use
`Content-Type: application/json; charset=UTF-8`, escape `/` as `\/`, and carry
non-ASCII text as raw UTF-8. ([observation])

**FR-006 - Request paths (observed).** Storage paths are appended to the
endpoint prefix without a separating `root` component: `{path}` is requested
as `/api/directory{path}` or `GET {path}`. The server decodes percent-encoded
UTF-8 segments, and also accepts unencoded UTF-8. ([observation])

**FR-007 - Request construction (client).** The client appends each path
segment to `http://{address}/`, percent-encoding it, and sets no request
timeout outside discovery. ([client])

### Endpoints

**FR-008 - Ping (observed).** `GET /api/ping` returns `200 OK` with
`Content-Type: text/plain; charset=UTF-8` and the 4-byte body `pong`.
([observation])

```text
pong
```

**FR-009 - Ping validation (client).** A ping succeeds only if the status is
2xx, the body is at most 64 bytes, and the body equals `pong` after trimming
whitespace. Larger bodies are rejected while reading. Connecting and
discovery both use this check. ([client])

**FR-010 - Device information (observed).** Three endpoints return JSON
objects: ([observation])

- `GET /api/get-platform-info` returns the string field `platform`.
- `GET /api/check-manage-storage-permission` returns the boolean field
  `isExternalStorageManager`, which reports Android's manage-external-storage
  permission.
- `GET /api/get-android-version` returns the number `SDK_INT` and the string
  `RELEASE`.

```json
{"platform":"android"}
{"isExternalStorageManager":true}
{"SDK_INT":33,"RELEASE":"13"}
```

**FR-011 - Storage details (observed).** `GET /api/get-storage-details`
returns a JSON array with one entry per content group: `DCIM`, `Pictures`,
`Movies`, `Music`, `Download`, and `Documents` were observed. Each entry has
the string fields `path`, `name`, and `rootPath`, and the byte counts `size`,
`totalBytes`, and `availableBytes`. `size` belongs to the group; `totalBytes`
and `availableBytes` repeat the capacity of the group's root. The request took
about 5 seconds. ([observation])

```json
[
  {
    "path": "/storage/emulated/0/DCIM",
    "size": 45441988872,
    "name": "DCIM",
    "totalBytes": 117673275392,
    "rootPath": "/storage/emulated/0",
    "availableBytes": 21686992896
  }
]
```

**FR-012 - Storage selection (client).** The client groups entries by
`rootPath` in first-seen order and takes each root's capacity from its first
entry. It selects the root with the greatest `totalBytes`, choosing the last
such root on a tie, and fails when the list is empty. Another root can be
selected by its exact `rootPath`. ([storage], [client])

**FR-013 - Directory listing (observed).** `GET /api/directory{path}` returns
a JSON object with `directories` and `files` arrays of entries; each array is
omitted when empty, and entries are not sorted. A trailing slash returns
`404`, as does `/api/directory` without a path. `/api/directory/` returns
`{"error":"path: \/ is not a directory"}`. A missing path or a file returns
`200 OK` with `{"error":"path: {path} is not a directory"}`. ([observation])

```json
{
  "directories": [
    {
      "name": "DCIM",
      "size": 3488,
      "path": "/storage/emulated/0/DCIM",
      "modified": 1698271261496,
      "extension": ""
    }
  ]
}
```

**FR-014 - Entry metadata (observed).** Each entry has the fields `name`,
`size`, `path`, `modified`, and `extension`. File sizes are in bytes;
directory sizes are filesystem values such as `3488`, not content totals.
`path` is absolute. `modified` is milliseconds since the Unix epoch and
matches the download's `Last-Modified` to the second. `extension` is the text
after the last dot in `name`, or empty when there is no dot; directories and
hidden names are included, so `.fn` has the extension `fn`. ([observation])

**FR-015 - Directory requests (client).** `directory(path)` joins the
segments of the selected root and of the relative path, dropping empty
segments, so leading, trailing, and repeated slashes are ignored. With no
segments left it requests `/api/directory/`. Omitted arrays decode as empty,
and entries keep the server's order. ([client], [directory])

**FR-016 - Download (observed).** `GET {path}` returns `200 OK` with the file
bytes, `Content-Length`, `Last-Modified`, `Accept-Ranges: bytes`, and
`Cache-Control: max-age=86400`, but no `Content-Type`; `Last-Modified` and
`Accept-Ranges` are sent twice. `HEAD` returns the same headers. A satisfiable
range returns `206 Partial Content` with `Content-Range`, such as
`bytes 0-3/2088`; an unsatisfiable one returns `416` with
`Content-Range: bytes */{size}`. A missing file or a directory returns `404`
with an empty body. ([observation], [range requests][rfc9110-range])

**FR-017 - Download handling (client).** `download_file(path)` strips one
leading slash, requests the remaining segments, and reads the whole body into
memory without range requests. It returns the bytes and the elapsed request
time. Error handling follows FR-019, except that a JSON error body is
recognized only when `Content-Type` starts with `application/json`. ([client])

### Errors

**FR-018 - Error responses (observed).** API endpoints report errors with
`200 OK` and a JSON body `{"error": string}`. Download and unknown paths
report errors with `404` and an empty body. ([observation])

```json
{"error":"path: \/root\/storage\/emulated\/0 is not a directory"}
```

**FR-019 - Error handling (client).** Any response body that decodes as an
object with a string `error` field is an API error, whatever its status.
Otherwise a non-2xx status is an HTTP status error carrying the URL, status,
and body, and a body that does not match the expected type is a format error.
([client])

## Success criteria

- **SC-001:** S1 returns exactly one result per live server name, with its
  IPv4 address when one answers, omits candidates that fail ping, and spends
  no more than `min(500 ms, t / 2)` on verification.
- **SC-002:** S2 selects the root with the greatest capacity and fails when
  the storage list is empty.
- **SC-003:** S3 requests the joined path, decodes omitted arrays as empty,
  reports `200 OK` error bodies as API errors, and lists percent-encoded
  UTF-8 names.
- **SC-004:** S4 returns as many bytes as the listed `size`, matches
  `modified` to `Last-Modified`, and reports `404` responses as HTTP status
  errors.

Each criterion applies only under its scenario's stated conditions.

## Observation record

The **(observed)** requirements come from WiFi File Transfer 4.1.2 (TXT
`isPro=false`) on Android 13 (SDK 33), probed on 2026-11-29 from a macOS host
on the same network. These commands reproduce them:

```sh
dns-sd -B _http._tcp local.
dns-sd -L "http:android" _http._tcp local.
dns-sd -G v4v6 Android_XXXXXXXX.local
curl -D - http://192.0.2.10:1234/api/ping
curl -D - http://192.0.2.10:1234/api/directory/storage/emulated/0
curl -D - -o /dev/null -H 'Range: bytes=0-3' \
  http://192.0.2.10:1234/storage/emulated/0/Download/example.cer
```

Observed download headers:

```text
HTTP/1.1 206 Partial Content
Server: Unknown/0.0
Last-Modified: Wed, 03 Apr 2024 11:10:53 GMT
Accept-Ranges: bytes
Last-Modified: Wed, 03 Apr 2024 11:10:53 GMT
Cache-Control: max-age=86400
Accept-Ranges: bytes
Content-Range: bytes 0-3/2088
Content-Length: 4
```

## Sources

[client]: ../src/lib.rs
[directory]: ../src/directory.rs
[discovery]: ../src/discovery.rs
[observation]: #observation-record
[rfc6762]: https://www.rfc-editor.org/rfc/rfc6762
[rfc6763]: https://www.rfc-editor.org/rfc/rfc6763
[rfc9110-range]: https://www.rfc-editor.org/rfc/rfc9110#name-range-requests
[storage]: ../src/storage.rs
