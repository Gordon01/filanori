# wfx-mock

Scripted implementation of `wfx::FileSystem`, using shared generated exports,
enumeration, and safe host callbacks. Control it through filesystem operations; the
[`wfx-host` scenario tests](../wfx-host/tests/scenarios.rs) use the same interface.
See the crate rustdoc for the JSON script schema and path conventions.

The mock's backend tests also drive the safe trait directly; `wfx-host` is an
integration consumer, not a separate implementation of the plugin infrastructure.

## Build

```sh
nix build .#wfx-mock
nix run .#wfx-host -- ./result/wfx-mock.wfx info
```

For development, `cargo build -p wfx-mock` produces
`target/debug/libwfx_mock.dylib` (`.so` on Linux).

## Manual testing

Add the plugin in your commander's WFX settings, using a build matching the
host OS and architecture. For Double Commander: Options → Plugins → WFX → Add,
then select `result/wfx-mock.wfx`. The macOS build is for Double Commander, not
Windows Total Commander.

1. Open the plugin: its root contains `scripts`, `logs`, and `files`.
2. Download an example from `scripts`, edit it locally, and upload it as a named
   JSON file. Uploading validates the script but does not activate it.
3. Press Enter on that script to activate it, then exercise operations in `files`.
   Press Enter again to restart the scenario.
4. View/download `logs/trace.json` to inspect calls. Delete it to clear the trace.
   `logs/status.json` shows the active script and last control error.

In-plugin instructions are available at `scripts/README.txt`. Scripts can also
be copied, renamed, overwritten, and deleted. Scripts and logs live in memory;
download scripts to retain them across plugin restarts. Changes to initialization
metadata require reopening the host. Separate one-shot CLI commands do not share
a session.
