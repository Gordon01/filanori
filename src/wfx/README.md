# wfx

Rust support for writing Unicode WFX filesystem plugins for Double Commander.
Implement `FileSystem` and use `wfx::export!` to generate the C ABI exports.
The macro always exports browsing; add an option only for each capability your
plugin supports. Optional WFX exports affect host-visible capabilities, so do
not export an operation merely to return “unsupported.”

## Choosing exports

```rust,ignore
wfx::export!(Backend);                       // Browse files and directories
wfx::export!(Backend, get);                  // Download from the plugin to a local path
wfx::export!(Backend, put);                  // Upload from a local path to the plugin
wfx::export!(Backend, get, put, status);     // Both directions and operation notifications
```

The option names match `FileSystem` methods. Add `rename`, `mkdir`, `delete`,
`remove_dir`, `disconnect`, `set_attr`, `set_time`, or `execute` only when the
backend supports those operations. `status` is an optional start/end
notification, not a read/write profile.

## First plugin

The [browse-only example](https://github.com/Gordon01/filanori/blob/master/src/wfx/examples/browse_only.rs)
is a complete `cdylib` plugin that displays `hello.txt` and deliberately does
not export download or upload. Build it with:

```sh
cargo build -p wfx --example browse-only
```

Load the resulting `browse-only` library in Double Commander. This example is
also built and loaded by the `wfx-host` integration test.

Host integrations are opt-in too: `crypt`, `default_params`, and `background`
enable their corresponding hooks. Use `temporary_panel` only for a temporary
file panel; it exports both `FsLinksToLocalFiles` and `FsGetLocalNameW`, whose
implementations must be thread-safe. Custom icons are not exported because the
current adapter does not provide icon data.

Append `finalize = cleanup` independently when a Double Commander
`ExtensionFinalize` hook is needed. See the [API docs](https://docs.rs/wfx) and
the macro's rustdoc example for a minimal backend.

## Implementation checklist

`W` denotes the UTF-16 variant.

- [x] `FsInitW`: backend initialization with safe host callbacks.
- [x] `FsFindFirstW`: begin directory listing.
- [x] `FsFindNextW`: advance listing.
- [x] `FsFindClose`: release listing (no `W` variant).
- [x] `FsGetDefRootName`: bounded root name (no `W` variant).
- [x] `FsGetFileW`: optional download with metadata/options; defaults to overwrite-only.
- [x] Safe progress, logging, request, and crypt callback wrappers.
- [x] Transfer options and file status codes; resume/move behavior is backend-defined.
- [x] Optional upload, rename/move, delete, mkdir/rmdir, attribute/time operations.
- [x] Optional execute, disconnect, status, crypt, and default-parameter hooks.
- [x] Temporary-panel mapping and background flags.
- [ ] Custom icon data, previews, and custom columns.

## Compatibility limits

- **Encoding/paths:** Unicode-only UTF-16 operations; no ANSI fallback or stubs.
  The non-W root-name function copies UTF-8 bytes, not Windows ANSI. Separators
  pass through unchanged; Total Commander documents backslashes, while the
  concrete Unix plugin uses slashes.
- **Transfers:** the default download implementation rejects resume/move.
  Backends may implement them via `get_with_options`; unsupported operations
  return explicit failures. Backends choose when to invoke callbacks and how to
  respond to cancellation.
- **Listings:** empty/error results share `INVALID_HANDLE_VALUE` without
  `SetLastError`. Default metadata retains zero creation/access times and the
  unknown write-time sentinel; backends may supply raw attributes/times/Unix mode.
- **Windows ABI:** exports/callbacks use `extern "C"`, not the ABI's `__stdcall`
  declarations (notably different on 32-bit Windows). Packed listing size is
  592 bytes; internal assertions do not validate Windows struct layout.

The root name is not part of remote paths and can be queried before
initialization. The ABI and host behavior have not been validated on Windows or
with Total Commander.

The [source repository](https://github.com/Gordon01/filanori) contains the
`wfx-mock` plugin and `wfx-host` integration tests. See rustdoc for API behavior
and examples.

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
