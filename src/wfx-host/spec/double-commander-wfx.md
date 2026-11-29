# Double Commander WFX host specification

## Context and scope

This specification describes how Double Commander loads and uses WFX filesystem
plugins. It is derived from
[doublecmd/doublecmd at commit `cca1b1be223d6af49b82a8e12b6a1db471edc2f7`](https://github.com/doublecmd/doublecmd/commit/cca1b1be223d6af49b82a8e12b6a1db471edc2f7).
The requirements describe the behavior of the cited source paths, including
their conditional branches; they are not claims about every WFX host.

The scope covers loading, initialization, callbacks, listing, metadata,
transfers, operation notifications, and the entry points for other filesystem
operations. Content-plugin and Double Commander extension APIs are included
only where they affect the filesystem plugin lifecycle. Unix record layouts
are specified explicitly; Windows uses the platform declarations.

`[W]` in a function name denotes its ANSI and Unicode forms. A requirement
referring to an optional function applies only when that function is exported.
Source links are pinned to the revision above.

## User scenarios and acceptance

### S1. Open a filesystem plugin

Given a previously unloaded plugin with a complete Unicode mandatory family,
default-parameter and background-flag exports, and a new root registry entry,
when its module is loaded and its file source is created, then the host calls
the default-parameter and background-flag exports during module loading,
calls `FsInitW` with the assigned plugin number and callbacks, and calls the
default-parameter and background-flag exports again. Crypt callbacks, when
exported, are registered after the second initialization pass. **FR-001,
FR-004, FR-005**

Given a complete ANSI mandatory family and an incomplete Unicode family, when
the module is loaded, then the ANSI family satisfies the loader. Enumeration
still selects its family according to the presence of `FsFindFirstW`.
**FR-001, FR-002**

### S2. Browse a directory

Given a panel path `/photos/` on Unix and an optional wide status export, when
listing returns `.`, `image.jpg`, and then the end of enumeration, then the
plugin receives `/photos`, the valid handle is closed once, `.` is omitted,
and a directory entry named `..` precedes `image.jpg`. The host sends LIST
START before enumeration and LIST END during finalization. **FR-007 through
FR-010**

Given a panel listing whose first call returns the invalid handle, when the
operation completes, then that handle is not closed and the panel list contains
the synthesized `..` entry. **FR-009**

Given a plugin-provided `..` entry, when listing completes, then that entry is
retained and no additional parent is inserted. **FR-009**

Given a valid listing handle and a cancellation raised after initialization,
when listing stops, then the valid handle is closed and the operation's
finalization sends LIST END if a status export exists. **FR-007, FR-009**

### S3. Download a selected file

Given one selected remote file, a reserved connection, and a conflict policy
that asks, when the first get returns `FS_FILE_EXISTS` and the user chooses
overwrite, then the host sends GET_SINGLE START, calls get with flags `0`,
retries once with flags `1`, and sends GET_SINGLE END during finalization.
The get calls receive the same remote-info object, initially populated from
the selected file. **FR-013 through FR-015**

Given an interactive conflict and `FS_FILE_EXISTSRESUMEALLOWED`, when the user
chooses resume, then the retry adds the resume flag. The interactive dialog
does not offer resume for `FS_FILE_EXISTS`. **FR-015**

Given overwrite was already selected before a non-move transfer, when the
plugin nevertheless returns an existence conflict, then the initial flags are
`1` and the retry flags are `2`: the helper adds `1` again rather than ORing
the overwrite flag. **FR-015**

Given `FS_FILE_NOTFOUND` from get, when the file is processed, then the host
reports the failure without a conflict retry. Given an existence conflict and
the skip decision, it makes no second transfer call and the helper returns OK.
**FR-015**

### S4. Respond to plugin callbacks

Given an active operation progress handler, when the plugin reports progress,
then the host routes the callback to that handler. If the operation is
stopping, the listing and transfer handlers return `1`. A missing thread-local
handler falls back to the handler registered for the plugin number.
**FR-017**

Given an input request with an output buffer, when the user accepts, then the
host copies the response into the buffer using the supplied maximum length.
When the user cancels or the request type is unknown, the callback returns
false and does not copy a response. **FR-019**

### S5. Perform other operations

Given a selected directory tree to delete, when deletion runs, then the host
discovers descendants and processes the resulting list in reverse order,
calling the file-delete export for files and the remove-directory export for
directories within the DELETE notification scope. **FR-021**

Given an execute operation returning `FS_EXEC_SYMLINK`, when the plugin
rewrites the remote-name buffer, then the host records the rewritten name as
the result. **FR-022**

### S6. Discover roots and file properties

Given a default root name `Network:/Photos`, when the plugin is registered,
then the root-name buffer length is `260` and the configured name becomes
`Network__Photos`. An absent or empty name uses the plugin filename without its
extension. **FR-006**

Given a successful Unix Unicode listing record with size-high `1`,
size-low `2`, and a zero creation time, when the host decodes it, then the
size is valid and equals `4294967298`, while the creation time is unavailable.
When the file is downloaded, its remote info contains size-high `1` and
size-low `2`. **FR-003, FR-011, FR-014**

Given a non-root directory existence check whose first call returns a valid
handle, when the check completes, then it closes that handle immediately and
reports the directory exists. If first returns the invalid handle, the host
instead searches the parent entries for an exact name match. **FR-012**

### S7. Copy a directory tree

Given one selected remote directory and a reserved connection, when it is
downloaded, then the host uses GET_SINGLE even if the directory contains
multiple files. Recursive enumeration skips both dot entries, creates the local
destination directory, and transfers the individual files. **FR-010, FR-013,
FR-016**

Given successful transfer and enabled time copying, when the source
modification time is valid, then download updates the local target time;
upload calls an exported plugin time setter with only the last-write pointer.
**FR-016**

### S8. Handle logs and stored credentials

Given a plugin callback context and no existing `/device` connection for that
plugin, when the host receives the log messages `connect /device` and
`disconnect /device` once each, then it adds and removes the connection path
`/device` respectively. **FR-018**

Given a registered crypt callback and no available master key, when a plugin
requests a no-UI password load, then the result is `FS_FILE_NOTFOUND` and the
wrapper does not copy a password to the output buffer. **FR-020**

### S9. Select capabilities and background work

Given `FsGetFileW` is the only optional filesystem operation export, when
capabilities are inspected, then listing, statistics, and copy-out are
available, while copy-in is not. **FR-023**

Given background flags DOWNLOAD and ASK_USER, when the download dialog opens,
then the background choice is visible and initially unchecked. When the user
checks it, `NeedsConnection` becomes false and a one-item download uses
GET_MULTI_THREAD. **FR-013, FR-024**

### S10. Reuse resources and retrieve an icon

Given a loaded module and an existing root registry entry, when another file
source is created for the same module and root, then the module is reused and
the file-source path does not repeat init, VFS initialization, or crypt
registration. **FR-004, FR-005, FR-025**

Given a busy reserved download slot, when another connection-requiring download
requests it, then that operation is queued. A connection-manager disconnect
action calls the plugin disconnect export with the connection root. **FR-025**

Given a wide custom-icon export and a requested size of `16`, when the host
requests an icon, then it calls the wide export with SMALL and BACKGROUND flags
(`3`) and a descriptor whose size is `16`. **FR-026**

## Functional requirements

### Loading, initialization, and ABI

**FR-001 - Mandatory exports.** The loader accepts either the complete ANSI
trio `FsInit`, `FsFindFirst`, and `FsFindNext`, or the complete Unicode trio
`FsInitW`, `FsFindFirstW`, and `FsFindNextW`. Both alternatives also require
`FsFindClose`. It checks the ANSI trio first; if that trio is incomplete, it
clears its three pointers and checks the Unicode trio. Missing mandatory exports
cause load failure and library release. ([loader])

**FR-002 - Export selection.** Enumeration selects the wide family when
`FsFindFirstW` is assigned; the next-call wrapper tests that same first-function
pointer before calling `FsFindNextW`. A complete ANSI trio does not cause a
partial Unicode family to be cleared. Other operation wrappers generally prefer
their wide export and independently fall back to their ANSI export. Paths are
converted to UTF-16 for wide calls and to system encoding for ANSI calls. Missing
get, put, and rename/move exports return `FS_FILE_NOTSUPPORTED`; missing
delete, remove-directory, attribute, time, disconnect, and local-name exports
return false. A missing status export has no effect.
([loader], [dispatch])

**FR-003 - ABI.** Plugin functions and callbacks use `cdecl` on Unix and
`stdcall` on Windows. The Unix SDK defines 32-bit `DWORD`, 16-bit `WCHAR`,
pointer-sized handles, and packed find-data records. The C SDK's ANSI and
Unicode find-data records are respectively 318 and 592 bytes: the filename
starts at byte 44 and contains 260 character units; the alternate filename
contains 14 units and starts at byte 304 or 564 respectively. The bundled
macOS Pascal FTP plugin clears a 2,120-byte Unicode find-data record, so the
host reserves that larger Unix buffer while decoding the shared 592-byte
prefix. A FILETIME has low and high 32-bit halves. Remote info contains
size-low, size-high, last-write FILETIME, and attributes, in that order, in 20
bytes. The 272-byte default-parameters structure contains size, version-low,
version-high, and a 260-byte INI filename.
([calling conventions][prototypes], [layouts], [structures][abi])

**FR-004 - Module initialization.** The module registry caches modules by
filename. On a successful new load, the loader resolves exports and runs VFS
initialization before recording the library handle. VFS initialization calls,
in order:

1. `FsSetDefaultParams`, with structure size, interface version high `2` and
   low `0`, and the system-encoded configuration filename ending in `wfx.ini`.
2. `FsGetBackgroundFlags`, or stores zero when that export is absent.
3. `ExtensionInitialize`, with extension startup information, when exported.
4. Content default-parameter and supported-field discovery; detect-string
   discovery is attempted when the current detect string is empty.

([module cache][cache], [loader], [VFS initialization][vfs-init],
[INI filename][ini-name])

**FR-005 - File-source initialization.** A new root-name registry entry gets
its index as plugin number. The host calls retained `FsInit` and then
`FsInitW`, when present, with matching progress, log, and request callbacks.
It ignores both return values, repeats VFS initialization, and registers
`FsSetCryptCallbackW` followed by `FsSetCryptCallback`, when present. Both
receive the plugin number as crypto number; the flag is
`FS_CRYPTOPT_MASTERPASS_SET=1` if a master password is configured, otherwise
zero. An existing root-name entry receives new callback context but skips
these initialization and registration calls. ([file-source initialization][source-init])

**FR-006 - Default root.** Plugin registration loads the module and, when
available, calls `FsGetDefRootName` with a 260-byte buffer and `maxlen=260`.
It replaces `\`, `/`, and `:` in the returned name with `_`. An absent or empty
name falls back to the plugin filename without its extension. This
registration path can request the name before file-source initialization.
The file-source address is `wfx://` followed by the configured root name.
([root name][root], [name repair][name-repair], [registration],
[file-source address][source-properties])

### Listing and metadata

**FR-007 - Operation lifecycle.** A list operation sends status START before
installing progress handlers and sends status END before clearing them in
finalization. The operation framework invokes finalization after successful
initialization when the operation completes normally or raises its handled
abort exception. Finalization is not guaranteed for an exception during
initialization or an unhandled exception. Status calls prefer the wide export.
([listing][list], [operation framework][operation-framework], [dispatch])

**FR-008 - Panel paths.** The panel-listing path removes one trailing directory
separator when the path has more than one character and the preceding
character is not a drive separator. A root consisting of a single separator
is retained. That normalized path is used for listing status and first-call
arguments. Recursive traversal constructs child paths with a trailing platform
directory separator. ([listing][list], [path helper][path-helper],
[recursive traversal][recursive])

**FR-009 - Panel enumeration.** The host calls `FsFindFirst[W]`, consumes the
first record if the handle is not `-1`, and calls `FsFindNext[W]` until false.
It skips `.`, retains any plugin-provided `..`, and inserts a synthetic
directory named `..` at index zero if none was returned. The insertion also
occurs when first returns `-1`. A valid handle is closed in a `finally` block
and the close result is ignored; the invalid handle is not closed on this
path. The first-call wrapper converts a caught Pascal exception into `-1`.
([listing][list], [find wrappers][dispatch], [invalid handle][invalid-handle])

**FR-010 - Recursive enumeration.** Recursive transfer tree building and
recursive file collection skip both `.` and `..`; they do not synthesize a
parent entry. They call first on each directory and, for a valid handle,
next until false and then close on normal completion. Recursive enumeration
can occur within the enclosing transfer, deletion, or
statistics operation's status scope. ([transfer tree][tree],
[recursive collection][recursive], [download], [delete],
[statistics])

**FR-011 - Find-data interpretation.** Successful records are decoded into
attributes, creation/access/write times, a signed 64-bit size, reserved fields,
filename, and alternate filename. A negative size is marked invalid. FILETIME
zero and `0xfffffffffffffffe` become an unavailable date/time. Without
`FILE_ATTRIBUTE_UNIX_MODE=0x80000000`, directory plus reparse-point indicates
a directory link. With that bit, `dwReserved0` supplies Unix mode, and a
directory/reparse hint together with symlink mode indicates a directory link;
the host also adds a directory mode bit in the applicable missing-type case.
([conversion][dispatch], [file properties][file-data], [time conversion][times],
[attribute constants][abi])

**FR-012 - Existence checks.** The root path is considered an existing
directory when a directory is requested. For another directory, the host
first tries enumerating that path and closes a valid first handle immediately.
If that does not establish existence, it enumerates the parent and compares
entry names exactly; file/directory options are then checked against the
matching entry. ([existence checks][exists])

### Transfers and status notifications

**FR-013 - Status scopes.** START is `0`, END is `1`. The transfer operations
send START before building the source tree and END during finalization. The
status path is the source selection path for downloads and internal
copy/move, and the target path for uploads. The operation code is:

| Operation | One selected item | More than one selected item | `NeedsConnection=false` |
| --- | --- | --- | --- |
| Download | `GET_SINGLE=2` | `GET_MULTI=3` | `GET_MULTI_THREAD=19` |
| Upload | `PUT_SINGLE=4` | `PUT_MULTI=5` | `PUT_MULTI_THREAD=20` |
| Internal copy/move | `RENMOV_SINGLE=6` | `RENMOV_MULTI=7` | Not selected by this condition |

The selection count is checked before recursive expansion. The notification
lifecycle has the finalization conditions in FR-007.
([download], [upload], [internal copy][internal-copy],
[internal move][internal-move], [constants][abi])

**FR-014 - Transfer dispatch and remote info.** For a regular source file the
host constructs remote info from the file's size halves, converted
modification time, and file-object attributes. It calls
`FsGetFile[W](remote, local, flags, info)` for download,
`FsPutFile[W](local, remote, flags)` for upload, and
`FsRenMovFile[W](old, new, move, overwrite, info)` for internal copy/move.
The internal wrapper derives the two booleans from the MOVE and OVERWRITE
bits. The same remote-info object is passed on a conflict retry; the host does
not rebuild it between calls. ([per-file transfer][process-file],
[transfer dispatch][transfer-dispatch], [time conversion][times])

**FR-015 - Conflicts and return codes.** The per-file helper initializes its
flags to zero, adds `MOVE=4` for a move and adds `OVERWRITE=1` when overwrite
is already selected. On `FS_FILE_EXISTS=1` or
`FS_FILE_EXISTSRESUMEALLOWED=7`, it resolves the configured policy or asks the
user. The interactive dialog offers resume only for result `7`.

- Skip returns `FS_FILE_OK` from the helper without a second transfer call.
- Overwrite adds `1`; resume adds `2`; the helper then makes one retry.
- The additions are arithmetic, not bitwise OR. Thus a non-move transfer
  already using flags `1` retries with flags `2` if overwrite is selected again.
- Other results do not enter this conflict branch. `FS_FILE_USERABORT=5`
  aborts the enclosing operation; other failures are reported.
- The enclosing processor treats the helper's skip result as OK and performs
  its ordinary success handling, including optional property copying.

The remaining result values are OK `0`, NOTFOUND `2`, READERROR `3`,
WRITEERROR `4`, and NOTSUPPORTED `6`. ([per-file processing][process-file],
[conflict dialog and property copying][helper], [constants][abi])

**FR-016 - Recursive transfer and times.** Copy-in, copy-out, and internal
copy tree builders follow links; the internal move tree builder does not.
The helper creates destination directories and processes children individually.
After a successful internal directory move it calls the remove-directory export
for the source directory.
For copy-out, destination names are passed through invalid-character
replacement. When time copying is enabled, copy-out sets the local target's
modification time if valid; other modes call `FsSetTime[W]` with only the
last-write time pointer populated. ([download], [upload],
[internal copy][internal-copy], [internal move][internal-move], [helper])

### Callbacks

**FR-017 - Progress.** Init receives ANSI and/or wide progress callbacks. The
wrappers preserve null source/target names and decode non-null names. Routing
uses the operation's thread-local handler first and otherwise the handler
associated with the plugin number. If neither exists, it emits a debug warning
and returns zero. Listing and transfer handlers return `1` when stopping;
transfer progress updates statistics from the reported percentage.
([callbacks], [listing][list], [download])

**FR-018 - Logging.** ANSI/wide log messages are decoded and routed to the
configured log output; important-error messages use error severity. When
callback context exists, disconnect messages update the connection registry;
nonempty connect messages do so as well. The connection path is the text after
the first space. Matching connections are reference-counted.
([log callbacks][callbacks], [connection registry][network-registry])

**FR-019 - Requests.** The request callback supports other text,
username/password, account, firewall username/password, target directory, URL,
and OK, yes/no, and OK/cancel messages. Empty titles use `Double Commander`;
several empty prompt texts use localized defaults. Password inputs are masked.
The wrapper reads the initial returned text, and on an accepted request copies
the result to a non-null returned-text pointer using the provided `MaxLen`.
Rejected or unknown requests return false without this copy.
([request callbacks][requests], [request constants][abi])

**FR-020 - Crypt.** When registered, the crypt callback supports saving,
loading, loading without UI, copying, moving, and deleting passwords grouped
by the plugin root. No-UI loading returns NOTFOUND if the master key is not
available. Storage outcomes map to OK, NOTSUPPORTED, WRITEERROR, READERROR,
or NOTFOUND. The wrapper copies the password output on success and only when
the output pointer is non-null. ([crypt callbacks][requests])

### Other operations and lifetime

**FR-021 - Mutation and statistics.** Mkdir, delete, attribute changes,
execution, and size calculation use status operation codes `10`, `8`, `9`,
`11`, and `12` respectively. Mkdir sends its status around the
`FsMkDir[W](full_path)` call only when the export exists. Delete builds a
recursive list, processes it in reverse, and chooses `FsDeleteFile[W]` or
`FsRemoveDir[W]` according to the entry type. Windows-style attribute changes
use `FsSetAttr[W]`; Unix permission changes use an execute verb beginning
`chmod `. Time changes call `FsSetTime[W]` with the selected time pointer and
the other time pointers null. ([mkdir][dispatch], [delete],
[properties][property-changes], [statistics])

**FR-022 - Execution and local mapping.** Execute uses the current directory
as remote name for verbs beginning `quote ` and otherwise uses the selected
absolute path. `FsExecuteFile[W]` receives a writable 260-unit remote-name
buffer. Results `0`, `1`, `-1`, and `-2` mean success, error, host execution,
and symbolic-link target respectively; for `-2`, the host reads back the
rewritten name. Configuration executes verb `properties` at the platform root.
`FsLinksToLocalFiles` advertises local links, and `FsGetLocalName[W]` can
rewrite a 260-unit buffer; the host reads the rewritten name when it returns
true. ([execution][execute], [configuration][vfs-init], [dispatch],
[file-source properties][source-properties])

**FR-023 - Capability discovery.** Listing and statistics are always exposed.
Put enables copy-in; get enables copy-out; rename/move enables internal copy
and move; delete enables delete; mkdir enables directory creation; execute
enables execution. Attribute setting, execution, or rename/move enables the
set-file-property operation. Custom icons and default views are advertised
when their respective ANSI or wide exports exist.
([file-source capabilities][source-properties])

**FR-024 - Background work.** Background flags are `DOWNLOAD=1`, `UPLOAD=2`,
and `ASK_USER=4`. Listing is advertised as main-thread work. Zero flags or
ASK_USER mark both transfer directions as main-thread by default; otherwise
each missing direction bit marks that direction as main-thread. With a
direction bit and ASK_USER, the transfer dialog offers an initially unchecked
background choice. A background choice sets `NeedsConnection=false`.
([properties][source-properties], [background options][background-ui],
[constants][abi])

**FR-025 - Scheduling and lifetime.** The host reserves connection objects
for upload, download, delete, and internal copy/move, with copy and move
sharing a slot; operations are queued when their slot cannot be acquired. A
connection-manager action calls `FsDisconnect[W]` with a connection root.
File-source destruction clears its callback registry entry. Module destruction
calls content-unloading and extension-finalization hooks when present, while
module unloading releases the library and clears export pointers.
([scheduling][connections], [disconnect], [file-source lifetime][source-init],
[module lifetime][loader])

**FR-026 - Custom icons.** The icon wrapper initializes an icon descriptor,
uses BACKGROUND and additionally SMALL for a 16-pixel request, and serializes
the call with an icon mutex. It prefers `FsExtractCustomIconW`, falls back to
ANSI, and uses the returned descriptor and extraction/ownership status when
adding the icon. ([icon wrapper][icons], [icon consumer][icon-consumer],
[icon constants][abi])

## Success criteria

- **SC-001:** S1 observes two default-parameter and background-flag calls
  around one Unicode init for the stated new-module/new-root case. The separate
  ANSI/partial-Unicode case loads and selects enumeration as specified.
- **SC-002:** S2 closes each valid enumeration exactly once, never closes the
  invalid handle, and produces exactly one synthesized parent when the plugin
  does not supply one. Its handled-cancellation case sends the final status.
- **SC-003:** S3 records two get calls for each retry case: flags
  `(0, 1)` for ask-then-overwrite, `(0, 2)` for ask-then-resume, and `(1, 2)`
  for preselected overwrite followed by another overwrite decision. The
  remote-info object is reused; skip and NOTFOUND do not trigger a retry.
- **SC-004:** S4 verifies both progress routing paths, the stopping return
  value, and accepted, cancelled, and unknown request outcomes.
- **SC-005:** S5 verifies reverse-order deletion and the rewritten symlink
  result separately.
- **SC-006:** S6 verifies the 260-byte root-name buffer, sanitization and
  fallback, the exact 64-bit size and size halves, the unavailable time, and
  both directory-existence paths.
- **SC-007:** S7 verifies GET_SINGLE for one selected directory, omission of
  both dot entries, per-file transfers, and direction-specific time copying.
- **SC-008:** S8 verifies connection-log registration and removal, plus the
  no-UI credential result and unchanged output on failure.
- **SC-009:** S9 verifies the capability selection, background default and
  GET_MULTI_THREAD notification after the user opts in.
- **SC-010:** S10 verifies module/root reuse, connection queueing, explicit
  disconnect, and the wide 16-pixel icon call.

Each criterion applies only under its scenario's stated conditions. Optional
exports and different plugin results produce the conditional behavior in the
functional requirements, not necessarily the same call trace.

## Sources

[abi]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/sdk/wfxplugin.h#L5-L205
[background-ui]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/fwfxplugincopymoveoperationoptions.pas#L160-L226
[cache]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/uwfxmodule.pas#L1060-L1076
[callbacks]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginfilesource.pas#L197-L324
[connections]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginfilesource.pas#L1173-L1305
[delete]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxplugindeleteoperation.pas#L69-L163
[disconnect]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/uconnectionmanager.pas#L59-L84
[dispatch]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/uwfxmodule.pas#L319-L543
[download]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxplugincopyoutoperation.pas#L62-L184
[execute]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginexecuteoperation.pas#L55-L93
[exists]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginfilesource.pas#L536-L620
[file-data]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginfilesource.pas#L644-L681
[helper]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginutil.pas#L261-L538
[icon-consumer]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginfilesource.pas#L1058-L1094
[icons]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/uwfxmodule.pas#L619-L653
[ini-name]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/uwfxmodule.pas#L198-L200
[internal-copy]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxplugincopyoperation.pas#L94-L172
[internal-move]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginmoveoperation.pas#L89-L169
[invalid-handle]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/sdk/wfxplugin.pas#L180-L187
[layouts]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/sdk/common.h#L8-L81
[list]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginlistoperation.pas#L39-L122
[loader]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/uwfxmodule.pas#L663-L863
[name-repair]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginutil.pas#L165-L178
[network-registry]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/uconnectionmanager.pas#L157-L205
[operation-framework]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/ufilesourceoperation.pas#L559-L633
[path-helper]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/components/doublecmd/dcstrutils.pas#L820-L829
[process-file]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginutil.pas#L374-L434
[property-changes]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginsetfilepropertyoperation.pas#L78-L221
[prototypes]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/uwfxprototypes.pas#L10-L86
[recursive]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginfilesource.pas#L785-L856
[registration]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/frames/foptionspluginswfx.pas#L166-L194
[requests]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginfilesource.pas#L326-L469
[root]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/uwfxmodule.pas#L915-L931
[source-init]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginfilesource.pas#L473-L534
[source-properties]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginfilesource.pas#L706-L773
[statistics]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxplugincalcstatisticsoperation.pas#L56-L139
[times]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginutil.pas#L144-L163
[transfer-dispatch]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginfilesource.pas#L887-L910
[tree]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxpluginutil.pas#L182-L222
[upload]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/filesources/wfxplugin/uwfxplugincopyinoperation.pas#L62-L184
[vfs-init]: https://github.com/doublecmd/doublecmd/blob/cca1b1be223d6af49b82a8e12b6a1db471edc2f7/src/uwfxmodule.pas#L865-L913
