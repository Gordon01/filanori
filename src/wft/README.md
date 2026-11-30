# WFT Rust client

`wft` implements the WiFi File Transfer Android app's HTTP protocol: listing, streaming and
resumable downloads, uploads, folder creation, copy, move, deletion to the app's trash, and
device information. Local files and synchronization are left to callers.

```no_run
use std::net::SocketAddr;

use wft::Wft;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let address: SocketAddr = "192.0.2.10:1234".parse()?;
    let wft = Wft::new(address).await?;

    println!("Selected storage: {}", wft.root());
    let directory = wft.directory("DCIM/Camera").await?;
    for file in directory.files {
        println!("{}: {} bytes", file.path, file.size);
    }
    Ok(())
}
```

`Wft::new` selects the internal storage root without waiting for the slow storage details;
use `Wft::storages` to fetch them and `Wft::select_storage` to choose another root. Directory, download, and write paths are
relative to the selected root, and write targets are full file paths; `download_file` accepts a returned file's server path.
`Download::into_reader` exposes a download body as an async reader, so it can be
streamed into an upload without buffering the whole file.

The server answers `200 OK` to most write requests whether or not they did anything, so
write methods check the result with a listing and return `Error::NotApplied` when it is
missing. The server never replaces files and has no rename, delete is a move to a flat
trash, and folders are copied by the client; see [`Overwrite`](https://docs.rs/wft/latest/wft/enum.Overwrite.html)
and the specification for the details.

`wft::discover` browses local `_http._tcp` mDNS services for WFT app instances
and returns those that answer `/api/ping`, with their advertised names and
socket addresses.

See the [API documentation](https://docs.rs/wft/latest/wft/) for method details and errors,
or the [protocol specification](https://github.com/Gordon01/filanori/blob/main/src/wft/spec/wifi-file-transfer.md)
for HTTP endpoints and discovery.
