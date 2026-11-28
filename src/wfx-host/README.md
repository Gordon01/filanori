# wfx-host

A minimal Double Commander simulator: loads a WFX plugin and replays DC's
Unicode calls (`FsInitW`, root name, listings, copy-out with overwrite
retry) on Unix. Find-data buffers are guarded, so overruns fail loudly.
See `cargo doc -p wfx-host --open` for the API.
ANSI-only plugins are unsupported; there is no ANSI fallback.

See the [Double Commander WFX specification](spec/double-commander-wfx.md)
for source-based behavior and acceptance scenarios.

## Tests

```sh
cargo test -p wfx-host                 # also run by `nix flake check`
cargo test -p wfx-host -- --ignored    # known ABI gaps in `wfx`
```

Tests build and load two plugins:

- `wfx-fixture`: in-memory edge cases for the Unicode `wfx` exports.
- `fs_plugin`: the real TotalDroid plugin, offline only.

## CLI

```sh
cargo run -p wfx-host -- <plugin> ls /192.168.1.9
cargo run -p wfx-host -- <plugin> get [--overwrite] /192.168.1.9/DCIM/a.jpg a.jpg
```
