# fast-sync

A Rust workspace for accessing files from the [WiFi File Transfer Android app](https://play.google.com/store/apps/details?id=com.techprd.filetransfer) over Wi-Fi.

## Crates

- [`wft`](src/wft/README.md): WiFi File Transfer protocol client.
- [`fast-sync`](src/fast-sync/README.md): CLI for file sync.
- [`fs_plugin`](src/fs-plugin/README.md): Total/Double Commander WFX plugin.
- [`wfx`](src/wfx/README.md): Reusable WFX ABI adapters with a safe filesystem trait.
- [`wfx-host`](src/wfx-host/README.md): Minimal Double Commander host for WFX ABI tests.
- `wfx-fixture`: In-memory WFX plugin loaded by `wfx-host` tests.

## Development

Install [Nix](https://nixos.org/) and [direnv](https://direnv.net/), then run
`direnv allow` from the repository root to load the development toolchain.
Alternatively, enter the shell with `nix develop`.

See each crate's README for usage and build instructions.
