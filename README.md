# Filanori

Filanori is a Double Commander filesystem plugin for browsing, downloading,
uploading, and managing files on devices running the
[WiFi File Transfer Android app](https://play.google.com/store/apps/details?id=com.techprd.filetransfer)
over Wi-Fi. It can also copy or move files and directories between devices.
Build it with `nix build .#filanori`, then add `result/filanori.wfx` in Double
Commander's filesystem-plugin settings.

## Using Filanori

Start the Android app's HTTP server before opening the `Filanori` root in
Double Commander. The plugin discovers devices on the local network when its
root is listed; direct numeric IP paths remain available. Only load trusted
plugins. See the [plugin README](src/filanori/README.md) for installation,
discovery, and usage details.

To inspect the built plugin with the host:

```sh
nix run .#wfx-host -- ./result/filanori.wfx info
nix run .#wfx-host -- --help
```

## Other crates

- [`phonecp`](src/phonecp/README.md): Resumable CLI for copying files between phones and computers.
- [`wft`](src/wft/README.md): WiFi File Transfer protocol client.
- [`wft-mock`](src/wft-mock/README.md): WiFi File Transfer server simulator, checked against a recorded phone.
- [`wfx`](src/wfx/README.md): WFX ABI adapters with a safe filesystem trait.
- [`wfx-host`](src/wfx-host/README.md): Unicode WFX host library and CLI modeled on Double Commander.
- [`wfx-mock`](src/wfx-mock/README.md): Scripted WFX plugin that records calls for host tests.

## Development

Install [Nix](https://nixos.org/) and [direnv](https://direnv.net/), then run
`direnv allow` from the repository root to load the development toolchain.
Alternatively, enter the shell with `nix develop`.

Run `nix flake check` for the configured checks. See each crate's README for
usage and build instructions.
