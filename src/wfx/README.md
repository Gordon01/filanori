# wfx

WFX export generation with a safe Rust backend trait.
Implement `FileSystem`, then invoke `wfx::export!(backend)` for six read-only
exports or `wfx::export!(backend, full)` for optional operations and callbacks.
See API docs and the example with `cargo doc -p wfx --open`.
Export edge cases are tested in `tests/export.rs`; host behavior in [`wfx-host`](../wfx-host/README.md).

## Implementation checklist

Checked means implemented/exported, **not full Total Commander SDK compliance**.
`W` denotes the UTF-16 variant.

- [x] `FsInitW`: backend initialization with safe host callbacks.
- [x] `FsFindFirstW`: begin directory listing.
- [x] `FsFindNextW`: advance listing.
- [x] `FsFindClose`: release listing (no `W` variant).
- [x] `FsGetFileW`: download with metadata/options; defaults to overwrite-only.
- [x] `FsGetDefRootName`: bounded root name (no `W` variant).
- [x] Safe progress, logging, request, and crypt callback wrappers.
- [x] Transfer options and file status codes; resume/move behavior is backend-defined.
- [x] Optional upload, rename/move, delete, mkdir/rmdir, attribute/time operations.
- [x] Optional execute, disconnect, status, crypt, and default-parameter hooks.
- [x] Local-name mappings, background flags, and default-icon request notifications.
- [ ] Custom icon data, previews, temporary-panel mapping, and custom columns.

## Compatibility limits

- **Encoding/paths:** Unicode-only UTF-16 operations; no ANSI fallback or stubs.
  The non-W root-name function still copies UTF-8 bytes, not Windows ANSI.
  Separators pass through unchanged; Total
  Commander documents backslashes, while the concrete Unix plugin uses slashes.
- **Transfers:** the default download implementation rejects resume/move.
  Backends may implement them via `get_with_options`; optional unsupported
  operations return explicit failures. Backends choose when to invoke callbacks
  and how to respond to cancellation.
- **Listings:** empty/error results share `INVALID_HANDLE_VALUE` without
  `SetLastError`. Default metadata retains zero creation/access times and the
  unknown write-time sentinel; backends may supply raw attributes/times/Unix mode.
- **Windows ABI:** exports/callbacks use `extern "C"`, not the ABI's `__stdcall`
  declarations (notably different on 32-bit Windows). Packed listing size
  is 592 bytes; internal assertions do not validate Windows struct layout.

The root name is not part of remote paths and can be queried before initialization.
Windows/Total Commander compatibility has not been established.

`wfx-mock` implements this trait and uses the same export adapter. It exercises
optional operations and structured call observation/fault injection; `wfx-host`
provides additional integration scenarios. See rustdoc for API behavior and examples.

## SDK references

- [Function checklist](https://ghisler.github.io/WFX-SDK/contents.htm)
- [Initialization](https://ghisler.github.io/WFX-SDK/fsinit.htm) and
  [root name](https://ghisler.github.io/WFX-SDK/fsgetdefrootname.htm)
- [Listings/error signaling](https://ghisler.github.io/WFX-SDK/fsfindfirst.htm) and
  [metadata](https://ghisler.github.io/WFX-SDK/win32_find_data.htm)
- [Downloads/flags](https://ghisler.github.io/WFX-SDK/fsgetfile.htm) and
  [progress](https://ghisler.github.io/WFX-SDK/progressproc.htm)
- [Unicode variants](https://ghisler.github.io/WFX-SDK/unicode_support.htm) and
  [ABI declarations](https://ghisler.github.io/WFX-SDK/fsplugin.h.htm)
