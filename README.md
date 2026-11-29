# fast-sync

A Rust workspace for accessing files from the [WiFi File Transfer Android app](https://play.google.com/store/apps/details?id=com.techprd.filetransfer) over Wi-Fi, with a sync CLI and a Double Commander filesystem plugin.

## Crates

- [`fast-sync`](src/fast-sync/README.md): CLI for downloading files from a device.
- [`wft`](src/wft/README.md): WiFi File Transfer protocol client.
- [`fs_plugin`](src/fs-plugin/README.md): Read-only TotalDroid WFX plugin for browsing and downloading.
- [`wfx`](src/wfx/README.md): WFX ABI adapters with a safe filesystem trait.
- [`wfx-host`](src/wfx-host/README.md): Unicode WFX host library and CLI modeled on Double Commander.
- [`wfx-mock`](src/wfx-mock/README.md): Scripted WFX plugin that records calls for host tests.

## Getting started

Start the Android app's HTTP server and use the device's IP address:

```sh
nix run .#fast-sync -- --ip 192.168.1.111 pull
```

See the [fast-sync README](src/fast-sync/README.md) for options and sync behavior.

To build the TotalDroid plugin on macOS and inspect it with the host:

```sh
nix build .#fs-plugin
nix run .#wfx-host -- ./result/TotalDroid.WFX info
nix run .#wfx-host -- --help
```

Only load trusted plugins. The plugin discovers WFT devices on the local network
when its root is listed; direct numeric IP paths remain available. See its
[discovery and installation instructions](src/fs-plugin/README.md).
The [host README](src/wfx-host/README.md) covers CLI usage and compatibility
limits, and links to the Double Commander behavior specification and tests.

## Development

Install [Nix](https://nixos.org/) and [direnv](https://direnv.net/), then run
`direnv allow` from the repository root to load the development toolchain.
Alternatively, enter the shell with `nix develop`.

Run `nix flake check` for the configured checks. See each crate's README for
usage and build instructions.
