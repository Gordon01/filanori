# wfx-host

A Double Commander–compatible WFX host: a library that loads Unicode WFX
plugins and drives them with DC's call order, arguments, and buffer sizes, plus
a CLI on top of it. ANSI-only plugins are unsupported. See
`cargo doc -p wfx-host --open` for the API and the
[Double Commander WFX specification](spec/double-commander-wfx.md) for the
source-based behavior it reproduces.

## Tests

```sh
cargo test -p wfx-host                 # also run by `nix flake check`
cargo test -p wfx -- --ignored         # known ABI gaps in `wfx`
```

`tests/scenarios.rs` replays the spec scenarios against
[`wfx-mock`](../wfx-mock), a scripted plugin that records every host call, and
compares the full call traces. `tests/fs_plugin.rs` loads the real TotalDroid
plugin offline.

## CLI

```sh
cargo run -p wfx-host -- <plugin> info
cargo run -p wfx-host -- <plugin> ls /192.168.1.9
cargo run -p wfx-host -- <plugin> --exists overwrite get /192.168.1.9/DCIM/a.jpg .
cargo run -p wfx-host -- <plugin> --help
```

Conflicts, errors, and plugin requests prompt on a terminal; otherwise they
use `--exists`, `--on-error`, and `--answer`.

## Deviations from DC

- One active host per process: plugin callbacks carry no host context.
- FILETIMEs pass through exactly, without DC's millisecond rounding.
- Execute and local-name buffers are larger than `MAX_PATH` for long names.
- Passwords live in memory; prompt texts approximate DC's localized strings.
- Rename masks, content plugins, read-only delete prompts, and connection
  queueing are out of scope.
