# wfx-mock

Scripted WFX plugin that exports every Unicode WFX function and records each
host call. The [`wfx-host` scenario tests](../wfx-host/tests/scenarios.rs)
script it through `MockScript` (JSON) and read the call trace with `MockTake`;
see the crate rustdoc for the script format.

## Build

```sh
nix build .#wfx-mock
nix run .#wfx-host -- ./result/wfx-mock.wfx info
```

For development, `cargo build -p wfx-mock` produces
`target/debug/libwfx_mock.dylib` (`.so` on Linux).

## Load into Double Commander

Open Options → Plugins → WFX → Add and select `result/wfx-mock.wfx`. Double
Commander never calls `MockScript`, so the plugin reports no root name and
lists nothing; use it only as a load smoke test.
