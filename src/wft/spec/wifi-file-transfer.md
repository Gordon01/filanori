# WiFi File Transfer protocol specification

## Context and scope

This specification describes how the WiFi File Transfer Android app announces
itself on the local network and serves files over HTTP, and how the `wft`
client uses that protocol. The app publishes no protocol documentation.

Requirements marked **(observed)** record server behavior seen from WiFi File
Transfer 4.1.2 on Android 13 (SDK 33) on 2026-11-29; see the
[observation record](#observation-record). Other app versions may differ.
Requirements marked **(web UI)** record behavior that the app's own browser
client requests but that was not exercised against a phone; see the
[web client][web-ui]. Requirements marked **(client)** describe the `wft`
crate and cite its source.

The scope covers service discovery, the HTTP transport, the API endpoints that
the browser UI served at `/` and `/app/` uses, file downloads, the write
operations (folder creation, upload, copy, move, and deletion), and the
client's streaming, resumable, and verified transfers. The server has
38 `/api/*` endpoints. Authentication is documented but was not exercised,
because login was disabled on the observed phone. Device-to-device direct
share is outside the scope, except for its pairing endpoints.

`{path}` denotes an absolute storage path such as `/storage/emulated/0/DCIM`.
`{enc}` denotes `{path}` percent-encoded as one URL segment, so every `/`
becomes `%2F`. Addresses in examples use documentation ranges.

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

Given a reachable server, when the client connects, then it pings the server
and selects the internal storage root derived from the trash paths, without
fetching the slow storage details. **FR-009, FR-012, FR-022**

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

### S5. Inspect the app and the network

Given a running server, when a client asks for application information, then
it learns the app version, whether the Pro edition runs, the feature list,
whether login is required, whether an SD card is present, the trash folder
locations, and the Wi-Fi link quality. **FR-020 through FR-023**

Given a server, when a client downloads the speed-test payload, then it
receives exactly 5 MiB and can compute the link throughput from the elapsed
time. **FR-024**

### S6. Page through media and search

Given a phone with photos, when a client lists photo albums and then requests
an album's photos in windows, then each window holds one item more than its
`LIMIT`, and the album list repeats an album once per photo. **FR-025,
FR-026, FR-027**

Given the text `report`, when a client searches files, then the server returns
the media-store files whose name contains it, case-insensitively, but no
folders and no hidden files. **FR-028**

Given a photo or a video, when a client asks for its thumbnail, then the
server generates a JPEG on demand and returns its path, which `GET` then
downloads. **FR-029**

### S7. Download several items as a zip

Given a folder path, when a client streams it as a zip, then the response is a
chunked `application/zip` body whose progress and per-file failures can be read
from `stream-result`. A request without a `path` zips the entire storage
root. **FR-030 through FR-032**

### S8. Create folders and upload files

Given a missing folder inside an existing parent, when a client creates it,
then the server answers `201 Created`; an existing folder gives `409`.
**FR-033, FR-034**

Given an upload whose multipart file name is `a/b.txt`, when it is posted to a
target folder, then the server creates the missing folders and saves the file
under a name that never replaces an existing file. **FR-035**

### S9. Copy, move, and delete

Given a file and a destination folder, when the client copies or moves it,
then the file lands in the destination under its own name, or under a
`_copy_N` name on a clash. Given a folder, the server creates an empty folder
at the destination and does not copy its contents. **FR-036**

Given a path, when the client deletes it, then the server moves it into a flat
trash folder. Deleting permanently works only on items that are already in the
trash, and emptying the trash removes all of them. **FR-037, FR-038**

### S10. Log in

Given a server with login enabled, when a client posts valid credentials, then
it receives a token and sends it as a bearer token on later requests.
**FR-039**

### S11. Manage files through the client

Given storage-relative paths, when a client downloads, uploads, creates,
copies, moves, or deletes, then each call streams or sends only what the
server supports, reports clashes and missing paths as typed errors, and
confirms the outcome with a listing, because the server answers `200 OK`
whatever it did. Given a partial download, when the client resumes at an
offset, then it receives the rest of the file, or the whole file when the
server ignores the range. Given a callback that stops an upload, then the
upload ends with a cancellation error. **FR-044 through FR-050**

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
TCP port `1234` and sends `Server: Unknown/0.0`. Read endpoints answer `GET`
and need no custom request headers; the write endpoints use `POST` and `PATCH`
(FR-033 through FR-038). `POST /api/ping` returns `404`. Unknown
paths return `404 Not Found` with an empty body. API responses, including
error bodies, carry these headers:
`Cache-Control: no-cache, no-store, must-revalidate, max-age=0`,
`Pragma: no-cache`, and `Expires: 0`; the `mkdir` and upload responses carry
`Cache-Control: max-age=86400` instead. JSON responses use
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

**FR-012 - Storage selection (client).** On connect the client selects the
internal storage root: the FR-022 `Root` with its `/.FileTransfer/.Trash`
suffix removed. On request it fetches FR-011, groups entries by `rootPath` in
first-seen order, and takes each root's capacity from its first entry. Another
root can be selected by its exact `rootPath` from that list. ([storage], [client])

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
recognized only when `Content-Type` starts with `application/json`. Large files
use the streaming `download` of FR-046. ([client])

### Errors

**FR-018 - Error responses (observed).** The directory endpoint reports errors
with `200 OK` and a JSON body `{"error": string}`. `stream-result` reports an
unknown stream with `404` and the same JSON. Download and unknown paths report
errors with `404` and an empty body. Validation and write errors use
`text/plain` bodies with real statuses (FR-034, FR-035, FR-041).
([observation])

```json
{"error":"path: \/root\/storage\/emulated\/0 is not a directory"}
```

**FR-019 - Error handling (client).** Any response body that decodes as an
object with a string `error` field is an API error, whatever its status.
Otherwise a non-2xx status is an HTTP status error carrying the URL, status,
and body, and a body that does not match the expected type is a format error.
([client])

### Application information

**FR-020 - Application and login information (observed).**
`GET /api/get-app-info` returns the string `version`, the number
`versionCode`, the boolean `isPro`, and the string array `features`.
`GET /api/login-enabled` returns the boolean `loginEnabled`. ([observation])

```json
{"version":"4.1.2","versionCode":40102,"isPro":false,"features":["browser-zip-download"]}
{"loginEnabled":false}
```

**FR-021 - Storage flags (observed).** `GET /api/has-sd-card`,
`/api/has-sd-card-read-only`, `/api/has-mounted-storage`, and
`/api/has-mounted-root-folder` each return a bare JSON boolean. All four were
`false` on the observed phone, which has no SD card. Without one,
`GET /api/directory/sd/` returns `404`. **(web UI)** The browser lists an SD
card through `/api/directory/sd/{path}` with the `/storage/emulated/N/` prefix
removed from `{path}`. ([observation], [web client][web-ui])

**FR-022 - Trash locations (observed).** `GET /api/get-trash-paths` returns
the strings `Root` and `SDCard`. `Root` is an absolute path that FR-013 lists;
`SDCard` is relative to an SD card and is not a listable path on the internal
storage. A trash folder without items lists as `{}`. ([observation])

```json
{"Root":"/storage/emulated/0/.FileTransfer/.Trash","SDCard":"/.FileTransfer/.Trash"}
```

**FR-023 - Wi-Fi status and certificate (observed).** `GET /api/wifi-status`
returns the strings `standard` and `band`, the number `linkSpeedMbps`, and the
boolean `isHotspot`. `GET /api/get-ssl-certificate` returns `404` with
`Content-Type: application/json` but the plain-text body
`No SSL certificate found` when no certificate is configured. ([observation])

```json
{"standard":"Wi-Fi 5 (802.11ac)","band":"5GHz","linkSpeedMbps":780,"isHotspot":false}
```

**FR-024 - Speed test (observed).** `GET /api/speed-test` returns `200 OK`,
`Content-Type: application/octet-stream`, and exactly `5242880` zero bytes. It
ignores `Range`, and `HEAD` returns the headers. About 10 MB/s was measured
on the observed network. ([observation])

### Media and search

**FR-025 - Paged requests (observed).** Paged endpoints take the required
query parameters `LIMIT` and `OFFSET` and return
`{"data":[...],"metadata":{"count":N,"position":P}}`. `OFFSET` is the 1-based
index of the first item and the window is inclusive, so the response holds the
items `OFFSET` through `OFFSET+LIMIT`: `LIMIT=1&OFFSET=1` returned 2 items.
`count` is the total number of items, and `position` is the 1-based index of
the last returned item. `OFFSET=0`, or an `OFFSET` past the end, returns
`{"data":[],"metadata":{}}`. **(web UI)** The browser requests
`OFFSET = pageIndex * 30 + 1` with `LIMIT=30`, so consecutive pages overlap by
one item. A client that wants `N` items sends `LIMIT=N-1`. ([observation],
[web client][web-ui])

```json
{"data":[{"id":1,"title":"a"},{"id":2,"title":"b"}],"metadata":{"count":4275,"position":2}}
```

**FR-026 - Albums (observed).** `GET /api/get-photo-albums` and
`GET /api/get-video-albums` return `{"data":[{"id":"…","title":"Camera"}],…}`
with the string fields `id` and `title`. The list holds one row for every
media file, not for every album: 4811 rows described 17 photo albums, and 421
rows described 12 video albums. A client must deduplicate by `id`. The web
client bundle contains no literal path for these two endpoints.
([observation])

**FR-027 - Media items (observed).** `GET /api/get-photos` and
`GET /api/get-videos` need the parameter `ALBUM`, an album `id`, with FR-025.
Their items have the number fields `id`, `width`, `height`, `date_modified`,
`latitude`, `longitude`, and `size`, the string fields `fileName`, `albumId`,
`creationDate` (ISO 8601), `nativeURL` (an absolute path), and `thumbnail`.
`GET /api/get-recent-files` and `GET /api/get-document-files` take FR-025 and
return items with `id`, `title`, `mime`, `display_name`, `nativeURL`, `size`,
`date_added`, and `date_modified`; `/api/get-documents` returns `404`. The
timestamps were milliseconds on the observed phone. **(web UI)** The browser
multiplies any timestamp below `1e10` by 1000, treating it as seconds.
`GET /api/get-musics` is not paged: it returns all 47 items with
`metadata` `{"count":47,"position":47}`. A music item adds `artist`,
`album`, `albumId`, and `duration` in milliseconds, and its `extension`
holds a MIME type such as `audio/mp4`. ([observation], [web client][web-ui])

**FR-028 - Search (observed).** `GET /api/search-files?LIMIT&OFFSET&FILE_NAME`
returns FR-025 pages of the items of FR-027. It matches `FILE_NAME` as a
case-insensitive substring of the file name in the Android media store, so
folders and hidden files, such as `DCIM` and `.fn`, are not found, and `%` and
`_` in the text act as unescaped SQL `LIKE` wildcards. An empty `FILE_NAME`
returns `400`. ([observation])

**FR-029 - Thumbnails and covers (observed).**
`GET /api/get-file-thumbnail?PATH={url-encoded path}&FILE_TYPE=FILE_TYPE.IMAGE`
(or `FILE_TYPE.VIDEO`) returns the path of a thumbnail as plain text with no
trailing newline, although its `Content-Type` is JSON:
`/storage/emulated/0/Android/data/com.techprd.filetransfer/files/thumbnails/{basename}.jpg`.
`GET` on that path returns a JPEG about 500 pixels wide. The server generates
it on demand and names it after the base name alone, so files with one name in
different folders share a thumbnail. A missing `PATH` still returns a path,
which then yields `404`, and an unknown `FILE_TYPE` is treated as an image.
`GET /api/get-music-album-cover?ALBUM_ID={id}` returns
`{"data":[{"album_art":"…/files/Pictures/{id}.jpg"}]}`; `GET` on that path
returns a 200 by 200 pixel JPEG. ([observation])

### Zip streaming

**FR-030 - Folder zip (observed).**
`GET /api/stream-folder-zip?path={path}&streamId={id}` returns `200 OK`,
`Content-Type: application/zip`,
`Content-Disposition: attachment; filename*=UTF-8''{Name}.zip`, and
`Transfer-Encoding: chunked`, without `Content-Length`. The client chooses
`streamId`; the browser uses `stream_{milliseconds}_{random}`. A file path
zips that file. **Omitting `path` zips the entire storage root:** about 238 MB
streamed before the probe stopped after 20 seconds. A `path` that does not
exist returns `200 OK` with an empty 22-byte zip, not an error. ([observation])

**FR-031 - Selection zip (observed).** `POST /api/stream-files-zip?streamId={id}`
with `Content-Type: application/json; charset=utf-8` and the body
`{"paths":[{path}…],"zipName":"x","streamId":"…"}` returns an
`application/zip` stream named `{zipName}.zip`. Paths that fail are skipped.
**(web UI)** The browser's hidden-form download instead posts the same object
as the form field `payload`. ([observation], [web client][web-ui])

**FR-032 - Stream progress and cancellation (observed).**
`GET /api/stream-result?streamId={id}` returns the string `streamId`, the
booleans `finished` and `aborted`, the numbers `bytesWritten`, `entriesDone`,
`totalEntries` (`-1` for a folder), and `failedCount`, and the array `failed`
of objects with `path`, `name`, `code`, and `detail`. The `code` values seen in
the bundle are `NOT_FOUND`, `PERMISSION_DENIED`, `READ_ERROR`, `INCOMPLETE`,
and `FOLDER_UNREADABLE`. An unknown id returns `404` with
`{"error":"Unknown streamId"}`. `POST /api/cancel-stream?streamId={id}` returns
`{"status":"not_found","streamId":"…"}` for an unknown or finished stream.
**(web UI)** The browser polls `stream-result` every second and calls
`cancel-stream` when the user cancels. ([observation], [web client][web-ui])

### Write operations

**FR-033 - Target folder form (observed).** `mkdir` and upload address the
target folder as one path segment followed by a slash, `/{enc}/`, for example
`/%2Fstorage%2Femulated%2F0%2FDownload%2Fscratch/`. The segment must hold the
absolute path: `Download%2Fscratch` returns
`400 Parent folder does not exist!`, and a request without the trailing slash
returns `404`. ([observation])

**FR-034 - Create a folder (observed).** `PATCH /{enc}/` with no body creates
the folder and returns `201 Created` with the text `Folder created!`. An
existing folder returns `409` with `Folder already exists!`, and a missing
parent returns `400` with `Parent folder does not exist!`. All three bodies are
`text/plain`, and the response carries `Cache-Control: max-age=86400`. Unicode
names are accepted, and so are `:` and `?`. An existing file at the path also
returns `409 Folder already exists!`, so a client cannot tell the two apart from
the status. The server does not normalize
`..`: `/scratch/../x` created `x` beside `scratch`. ([observation])

**FR-035 - Upload (observed).** `POST /{enc}/` with
`Content-Type: multipart/form-data` saves the file part. Its `filename`, not
its field name, is the target name relative to the folder, and it may hold
subpaths such as `a/b/c.txt`. The server creates missing subfolders, and also
a missing target folder, and answers `200 OK`. It never replaces an existing
file: a clash is saved as `name_1.ext`. Components of `..` are neutralized, so
`../esc.txt` stayed inside the target folder. The response body is
`text/plain` and always reads ` is uploaded to 'uploads/{filename}'`, with a
leading space and whatever folder was used, so it must not be parsed. A body
that is not multipart returns `400` with the text
`Upload interrupted: Failed to parse multipart: Content-Type should be multipart/* but it is {type}`,
and a target of `/` returns
`500 /r.txt: open failed: EROFS (Read-only file system)`. When the client
closes the connection mid-body, a body cut off after about 0.5 MB left no file,
but one cut off after about 1.5 MB stayed under the target name with the bytes
received, kept growing for about 0.5 s, and was still there 20 s later. **(web UI)** The
browser reads status `401` as an expired session, `413` as too large, `403` as
no permission, `404` as a missing folder, and `500` or above as a failed save,
and recognizes the messages `no space left` and `upload interrupted`.
([observation], [web client][web-ui])

**FR-036 - Copy and move (observed).** `POST /api/copy-files` and
`POST /api/move-files` with `Content-Type: application/json` and the body
`{"filePaths":[{path}…],"destinationPath":{path}}` return `200 OK` with an empty
body. `destinationPath` is the parent folder, and an item keeps its base
name; a rename is not possible. A missing destination is created, and missing
sources are ignored. A clash saves `name_copy_1.ext`, and an extensionless
name gets a trailing dot, `name_copy_1.`. A body without the fields, `{}`,
still returns `200`. A body without the JSON content type returns `415`, and
invalid JSON returns `500` with the Gson exception as text, for example
`java.lang.IllegalStateException: Expected BEGIN_OBJECT but was STRING at line 1 column 1 path $`.
A file is copied or moved completely. **A folder copy is not:** the server
creates an empty folder at the destination without its contents. In the
recorded transcript, a folder move into a destination without that name moved
the folder with its contents, but an earlier probe saw a move leave the source
folder in place, so the client does not rely on folder moves (FR-049).
([observation], [transcript])

**FR-037 - Delete to the trash (observed).** `POST /api/delete-files` with
`{"filePaths":[{path}…]}` returns `200 OK` with an empty body and moves each
item into the `Root` trash folder of FR-022. The trash is flat: an item is
stored under its base name only, a clash becomes `name_copy_1.ext`, and a
folder moves with its contents. A missing path is ignored with `200`.
([observation])

**FR-038 - Delete permanently and empty the trash (observed).**
`POST /api/delete-permanently` takes the body of FR-037 and removes only items
that are inside the trash folder, folders recursively. For a file, an empty
folder, or a non-empty folder anywhere else it returns `200` and removes
nothing. `POST /api/empty-trash?IS_SD_CARD=false` returns `200` and empties the
trash. A path that does not exist is ignored with `200`. ([observation])

### Authentication and pairing

**FR-039 - Login (web UI).** When `loginEnabled` is true, the browser posts
the multipart fields `username` and `password` to `POST /api/login`, expects
`{"token": string}`, and sends `Authorization: Bearer {token}` on every later
request. A `401` or `403` response makes it log out, and `POST /api/logout`
ends the session. On the observed phone, where login is disabled, `login` and
`logout` return `404`, and a bearer header is ignored. ([web client][web-ui],
[observation])

**FR-040 - Direct-share pairing (web UI).** `GET /api/connect` returns
`200 OK` with the `text/plain` body `Connected`, and may make the phone ask the
user to accept the pairing. `POST /api/validate-code` takes a JSON body such as
`{"code":"0000"}` and a `Requester` header naming the device, and a wrong code
returns `403` with `Invalid code`. The browser then uploads to
`POST {base}/direct/root/` with a multipart `file`, the bearer token, and a
`file-name` header. Only the first two requests were exercised.
([observation], [web client][web-ui])

### Server behavior

**FR-041 - Validation errors (observed).** A missing or malformed query
parameter on the paged, search, thumbnail, and cover endpoints returns `400`
with a `text/plain` body, not `{"error":…}`: `LIMIT query param cannot be null or empty`, `ALBUM query param cannot be null or empty`, `FILE_NAME query param cannot be null or empty`, `ALBUM_ID query param cannot be null or empty`, or
`For input string: "abc"` for a bad number. A `GET` on a `POST`-only endpoint
returns `404`. ([observation])

**FR-042 - Cross-origin access and verbs (observed).** `OPTIONS` returns `200`
with `Access-Control-Allow-Origin: *`,
`Access-Control-Allow-Methods: DELETE, OPTIONS, PATCH`,
`Access-Control-Allow-Headers` naming `Authorization`, `Content-Type`, and
`Cookie`, and `Access-Control-Max-Age: 86400`. Any web page opened on a device
in the same network can therefore call a server that has login disabled. The
server does not route `DELETE`: it answered `404` for a folder, for the same
folder without its slash, and for `/api/delete-files`, and removed nothing.
([observation])

**FR-043 - Result reporting (observed).** Copy, move, delete, permanent
delete, and empty-trash return `200 OK` with an empty body when they ignored a
missing source, skipped a path outside the trash, or copied only the top of a
folder. A client has to list the affected folders to learn the outcome.
([observation])

### Client operations

**FR-044 - Paths (client).** Write operations and `download` take paths relative
to the selected storage root; `download_file` takes the absolute `path` of a listed entry.
Empty and `.` segments are dropped. A `..` segment or a control character
makes the call fail with `InvalidPath` before any request, because the server
does not normalize them (FR-034). A file name must also be nonempty and free of
`/` and `"`. An empty path never reaches the server, so the storage root cannot
be created, trashed, or used as a folder source. ([client], [path])

**FR-045 - Verified outcomes (client).** Because of FR-043, mutating calls list
the affected folders and fail with `NotApplied` when the expected entry or size
is absent. `stat(path)` sends FR-016 `HEAD` and lists `path` as a folder at the
same time: a listing makes it a folder, `200 OK` a file of `Content-Length`
bytes, and `404` with a failed listing `None`. It never lists the parent, which
can take seconds (FR-051). A listing whose error ends in `is not a directory`
(FR-018) maps to `NotFound`. ([client], [ops])

**FR-046 - Streaming download (client).** `download(path, offset)` joins `path`
to the storage root and sends `GET`, with `Range: bytes={offset}-` when `offset` is
above zero. A `206` reports the offset and, from `Content-Range` or the length,
the total size. A `200` reports offset zero, so a caller sees that the server
ignored the range and restarts the file. `chunk()` reads the body without
buffering it; `into_reader()` consumes the remaining body as an async reader for
streaming into an upload or another consumer. Other statuses follow FR-019.
([client], [download])

**FR-047 - Folders and trash (client).** `mkdir(path)` follows FR-034: `201`
succeeds, `409` is `AlreadyExists` for a folder or a file, and `400 Parent folder does not exist` is `NotFound`. `trash(paths)` posts FR-037 with absolute paths
and sends nothing for an empty list. `empty_trash()` posts FR-038 with
`IS_SD_CARD=false`. ([client], [ops])

**FR-048 - Upload (client).** `upload(target, reader, length, overwrite, progress)` first stats the
target (FR-045): a folder there is `IsDirectory`, and an existing file is `AlreadyExists`
under `Overwrite::Fail` or moved to the trash under `Overwrite::Replace`. It
then streams one multipart part of exactly `length` bytes, named per FR-035
with the raw UTF-8 final name of `target`, and requires the target to stat as a file of that
size afterwards. A missing folder is created by the server. `progress` receives the bytes read so far, and `Break` ends the
request with `Cancelled`. When the body fails or is cancelled, the client polls
the target for up to 2 s and moves the partial file of FR-035 to the trash, as
a best effort. ([client], [upload])

**FR-049 - Copy and move (client).** `copy_file` and `move_file` take a file
and its full target path, whose name must match (FR-036 cannot rename), or they
fail with `RenameUnsupported`; `copy_dir` and `move_dir` take a
folder and the full destination path. The client checks both sides first and
fails on the same folder, a folder where a file is expected, a missing source,
and a clash under `Overwrite::Fail`; under `Replace` it trashes the clashing
files first, so FR-036 never renames to `_copy_N`. After the request it checks
the destination size and, for a move, that the source is gone. A single file is
checked with `stat` (FR-045), so a missing destination folder is created by the
server; folder contents are checked with listings. A folder is processed level by level: the destination is created or
merged, which needs an existing parent and must not lie inside the source, files
go in one request per folder (FR-036), and a move trashes the emptied source
last. A failure leaves the work done so far. ([client], [copy])

**FR-050 - Information (client).** `app_info`, `login_enabled`, `wifi_status`,
`trash_paths`, `storage_flags`, and `speed_test` decode the shapes of FR-020
through FR-024. `speed_test` times the download and fails when the body
exceeds 16 MiB. ([client], [info])

### Performance

**FR-051 - Latency (observed).** Over Wi-Fi 5 with a 6 ms round trip, most
endpoints answer in 10 to 20 ms and a listing adds about 0.2 ms per entry, but
a camera folder of 5462 files took 8.3 s to list, about 1.5 ms per entry.
`get-storage-details` takes 1.7 to 3.1 s, so `Wft::new` avoids it. Bulk operations cost per item: about 30 ms per path for copy, move,
and delete, about 7 ms per file to trash a folder, and about 17 ms per file to
empty the trash, so 1000 files took 7 s and 18 s. A single upload or download
reaches 11 to 12 MB/s for files of 16 MiB or more, and four in parallel share
about 13 MB/s. A slow call does not delay other requests. ([observation])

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
- **SC-005:** S5 reads `get-app-info`, `login-enabled`, the four storage flags,
  `get-trash-paths`, and `wifi-status` as the shapes in FR-020 through FR-023,
  and the speed-test body is exactly `5242880` bytes.
- **SC-006:** S6 receives `LIMIT+1` items for a window inside the list and an
  empty `data` array for `OFFSET=0`, reduces the album list to one entry per
  `id`, and finds no folders by search.
- **SC-007:** S7 receives `application/zip` for a folder or a selection and
  never requests `stream-folder-zip` without a `path`.
- **SC-008:** S8 gets `201` for a new folder, `409` for an existing one, and
  `400` for a missing parent; an upload that clashes is saved under a new
  name and leaves the existing file unchanged.
- **SC-009:** S9 finds a copied or moved file under the destination, finds a
  trashed item in the trash folder, finds nothing removed by
  `delete-permanently` outside the trash, and finds the trash empty after
  `empty-trash`.
- **SC-010:** S11 returns the bytes after the offset for a `206`, restarts at
  offset zero for a `200`, and never writes outside the requested path.
- **SC-011:** S11 never loses a file: `Overwrite::Replace` leaves the old file
  in the trash, a clash under `Overwrite::Fail` changes nothing, and a call the
  server ignored returns `NotApplied`.
- **SC-012:** S11 ends an upload whose callback returns `Break` with `Cancelled`
  and leaves no partial file in the target folder of the observed phone.
- **SC-013:** The `wft-mock` simulator answers the recorded script of S3, S4,
  S5, S8, and S9 with the statuses, content types, ranges, and normalized
  bodies of the phone, step for step. ([transcript])

S10 has no criterion because login was disabled on the observed phone. Each
criterion applies only under its scenario's stated conditions.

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

The read-only endpoints of FR-020 through FR-029 reproduce with `curl` and the
paths given in each requirement, for example:

```sh
curl http://192.0.2.10:1234/api/get-app-info
curl 'http://192.0.2.10:1234/api/search-files?LIMIT=2&OFFSET=1&FILE_NAME=jpg'
curl -D - -o /dev/null http://192.0.2.10:1234/api/speed-test
```

The write requirements were probed only inside a scratch folder, which was
then deleted permanently, and the trash was emptied. Never run a request
without a `path` against `stream-folder-zip` (FR-030). The client of FR-044
through FR-049 was then run against the phone through an ignored test, which
also found that an upload with an explicit part length works, and that raw
UTF-8 names containing `#` and spaces are stored as sent. A cancelled upload
left a partial file, as FR-035 describes.

```sh
S=%2Fstorage%2Femulated%2F0%2FDownload%2Fscratch
curl -X PATCH -D - http://192.0.2.10:1234/$S/
curl -F 'file=@a.txt;filename=dir/a.txt' http://192.0.2.10:1234/$S/
curl -H 'Content-Type: application/json' \
  -d '{"filePaths":["/storage/emulated/0/Download/scratch/dir"]}' \
  http://192.0.2.10:1234/api/delete-files
curl -X POST 'http://192.0.2.10:1234/api/empty-trash?IS_SD_CARD=false'
```

The write behavior of FR-033 through FR-038 is also kept as a transcript of
71 requests and responses, recorded on the same phone on 2026-11-30 by the
`wft-mock` test `record_the_phone` inside a scratch folder, and replayed
against the simulator by `simulator_matches_the_recording` ([transcript]).

The **(web UI)** requirements come from the Angular bundle `main.*.js` that the
app serves at `/app/`, version `main.d8fbc3f1b19bc6b7.js` for 4.1.2.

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
[copy]: ../src/copy.rs
[directory]: ../src/directory.rs
[discovery]: ../src/discovery.rs
[download]: ../src/download.rs
[info]: ../src/info.rs
[observation]: #observation-record
[ops]: ../src/ops.rs
[path]: ../src/path.rs
[rfc6762]: https://www.rfc-editor.org/rfc/rfc6762
[rfc6763]: https://www.rfc-editor.org/rfc/rfc6763
[rfc9110-range]: https://www.rfc-editor.org/rfc/rfc9110#name-range-requests
[storage]: ../src/storage.rs
[transcript]: ../../wft-mock/fixtures/phone-4.1.2.json
[upload]: ../src/upload.rs
[web-ui]: http://192.0.2.10:1234/app/
