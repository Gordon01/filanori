# wfx

Read-only WFX export generation with a safe Rust backend trait.
Implement `FileSystem`, then invoke `wfx::export!(backend)` in a cdylib.
See API docs and the example with `cargo doc -p wfx --open`.

## Implementation checklist

Checked means implemented/exported, **not full Total Commander SDK compliance**.
`W` denotes the UTF-16 variant.

- [x] `FsInit` / `FsInitW`: backend initialization; host callbacks ignored.
- [x] `FsFindFirst` / `FsFindFirstW`: begin directory listing.
- [x] `FsFindNext` / `FsFindNextW`: advance listing.
- [x] `FsFindClose`: release listing (no `W` variant).
- [x] `FsGetFile` / `FsGetFileW`: download; overwrite flag only.
- [x] `FsGetDefRootName`: bounded root name (no `W` variant).
- [ ] Host progress/cancellation, logging, and request callbacks.
- [ ] Resume/move download semantics and transfer status codes 5-7.
- [ ] Upload, rename/move, delete, mkdir/rmdir, attribute/time changes.
- [ ] Execute, disconnect, status, crypt, and default-parameter hooks.
- [ ] Icons/previews, temporary-panel mapping, custom columns, background flags.

## Compatibility limits

- **Encoding/paths:** byte entry points use lossy UTF-8, not Windows ANSI.
  Wide entry points use UTF-16. Separators pass through unchanged; Total
  Commander documents backslashes, while the concrete Unix plugin uses slashes.
- **Transfers:** resume/move bits are ignored, not rejected. Plugin number,
  host callbacks, and remote metadata are unused; progress/cancellation is absent.
- **Listings:** empty/error results share `INVALID_HANDLE_VALUE` without
  `SetLastError`. Timestamps are zero, not the SDK unknown-write-time sentinel
  (`high = 0xFFFFFFFF`, `low = 0xFFFFFFFE`).
- **Windows ABI:** exports/callbacks use `extern "C"`, not the SDK's `__stdcall`
  declarations (notably different on 32-bit Windows). Packed listing sizes
  are 318/592 bytes; internal assertions do not validate Windows struct layout.

The root name is not part of remote paths and can be queried before initialization.
Windows/Total Commander compatibility has not been established.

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
