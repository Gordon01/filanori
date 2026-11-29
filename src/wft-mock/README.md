# wft-mock

In-process simulator of the WiFi File Transfer server for the `wft` and
`wfx-host` tests. It keeps an in-memory storage and answers the HTTP API on a
loopback port, following the write behavior of the
[specification](../wft/spec/wifi-file-transfer.md). See the crate rustdoc for
its API.

[`tests/transcript.rs`](tests/transcript.rs) replays a request script against
the simulator and compares every response with
[a recording of a phone](fixtures/phone-4.1.2.json). To record again after
changing the script:

```sh
WFT_ADDR=192.168.1.8:1234 cargo test -p wft-mock --test transcript -- --ignored
```

The recorder works only in `Download/wftr-scratch` and on trash items named
`wftr-*`, refuses to start when either exists, and removes them afterwards.
