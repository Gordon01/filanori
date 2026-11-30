# Filanori WFX plugin

This is a Double Commander WFX plugin backed by the
[WiFi File Transfer (WFT) API](../wft/README.md). It connects to
devices by IP address, lists their selected storage roots, and transfers and
manages files.

The reusable [`wfx`](../wfx) crate handles the host ABI through a safe
`FileSystem` trait. This crate implements that trait with WFT operations and
uses `wfx::export!` to generate the C exports, including its finalization hook.
The plugin forbids handwritten unsafe code.

Listing and transfer operations acquire the shared plugin, lazily initializing logging and the
runtime without contacting any device. Explicit host initialization uses the
same path; subsequent operations reuse the plugin.
Plugin initialization failures are cached until the plugin is reloaded.
The plugin connects on the first device operation and caches successful
connections by IP address and port. Each device uses its own storage root with
the greatest reported capacity. Failed device connections are reported and can be
retried.

The plugin root is displayed as `Filanori` in Double Commander and contains
devices discovered by browsing local mDNS `_http._tcp` services and verifying
their `/api/ping` response. A root listing returns the last successful snapshot
immediately and starts a two-second background scan; refresh the root to show
new results. Discovery errors preserve the previous snapshot. Discovery starts
only during an actual root-list operation, not when navigating directly to an
IP-address path. Direct numeric IP paths continue to connect without discovery.
Entries display the app name and address, for example
`filetransfer56 (192.168.1.2)`. Port 1234 is omitted; nondefault ports are
included. A configuration UI is not implemented.

## Operations

| Double Commander action | Behavior |
| --- | --- |
| List | Names, sizes, and modification times. |
| Copy from a device | Streamed to disk with progress, abort, and resume of partial files. |
| Copy to a device | Streamed upload with progress and abort; resume is not supported. A name clash asks to overwrite, and the replaced file goes to the phone's trash. |
| Copy or move within a device | Per file; directories are merged by name. |
| Copy or move between devices | Files are streamed directly to the target; directories are transferred recursively. A move trashes source entries only after their target copies succeed. |
| Rename (F6) | Directories can be renamed. A file keeps its name and can only change directory, because the app has no rename call. |
| Delete | Moves to the phone's trash (`.FileTransfer/.Trash`); nothing is deleted permanently. |
| Create directory | Succeeds when the directory already exists, so copied trees merge. |

Setting attributes or times and executing files are not supported.

## Remote paths

Remote names are decoded by `wfx`, then parsed by this plugin's safe backend adapter.
This plugin uses the forward slashes supplied by Double Commander on Unix,
rather than the backslashes described in the
[WFX SDK](https://ghisler.github.io/WFX-SDK/fsfindfirst.htm).
`Filanori` is not part of the remote name.

Examples (remote names, not local filesystem paths):

```text
/                                    Plugin root
/192.168.1.9                         Device root, using port 1234
/filetransfer56 (192.168.1.2)        Discovered device root
/filetransfer56 (192.168.1.2)/DCIM/  Discovered device directory
/192.168.1.9/DCIM/Camera/            Directory (trailing slash preserved)
/192.168.1.9:8080/DCIM/a.jpg         File on a nondefault port
/::1/DCIM                            IPv6 device using port 1234
/[::1]:8080/DCIM/a.jpg               IPv6 device with an explicit port
```

Device paths accept numeric IP addresses or discovered app names followed by
their numeric IP address in parentheses; hostnames are not used to connect.
Downloads require a nonempty file path beneath a device, with no trailing
slash. Parsing requires a leading slash and a valid device address; the
remaining path is not normalized or checked component by component. Case and Unicode names are preserved.

Internally, listing accepts `RemotePath::Root` or `RemotePath::Device(DevicePath)`.
Downloads accept only `DevicePath`, which contains an address and a
storage-relative path. File-specific validation happens in the backend adapter.
The relative path is passed directly to WFT without separator conversion.
It never includes the device address or the plugin root name.

## Build and install

Build the plugin from the repository root:

```sh
cargo build --release -p filanori
```

On macOS the library is `target/release/libfilanori.dylib`. Add it in Double
Commander's filesystem-plugin settings, then open the `Filanori` root. A
connection or request failure is written to `~/Library/Logs/filanori/plugin.log`.

The Nix package can also be built from the repository root:

```sh
nix build .#filanori
```

The resulting plugin is `result/filanori.wfx`. Existing TotalDroid
installations must be updated to use the renamed plugin.

## References

- [Double Commander plugin development](https://github.com/doublecmd/doublecmd/wiki/Plugins-development)
- [Total Commander WFX SDK](https://ghisler.github.io/WFX-SDK/contents.htm)
