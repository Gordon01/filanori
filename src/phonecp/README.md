# phonecp

Copy files and whole folders between Android phones and computers over network.

`phonecp` talks to the free
[WiFi File Transfer](https://play.google.com/store/apps/details?id=com.techprd.filetransfer)
app running on each phone.

## Features

- **Any direction:** phone → phone, phone → computer, computer → phone.
  Phone-to-phone copies stream through your computer without saving files to its disk.
- **Resumable:** press Ctrl-C, lose Wi-Fi or close the laptop, then run the same command
  again.
- **Interactive or scriptable:** run `phonecp` to find phones on your network and browse
  their folders, or pass everything on the command line for scripts.
- **Free-space aware:** if the destination is short on space, it copies as many files as
  fit, then lets you free space and continue.

## Quick start

1. Install:

   ```sh
   cargo install phonecp
   # or, with Nix:
   nix run github:Gordon01/filanori#phonecp
   ```

2. On each phone, open WiFi File Transfer and start its server.

3. Run `phonecp`, pick a source and a destination, and the copy starts.

Or name both ends directly:

```sh
# Phone to phone
phonecp copy /192.168.1.11/DCIM /192.168.1.12/Backup/DCIM

# Phone to computer
phonecp copy /192.168.1.11/Pictures ~/phone-backup

# In a script: never prompt, skip files that already exist
phonecp copy ~/Music /192.168.1.12/Music --non-interactive --on-conflict skip
```

If a copy stops for any reason, run the same command again to continue.

## Paths

| Path | Meaning |
| --- | --- |
| `/192.168.1.11/DCIM` | `DCIM` on the phone at that address (default port 1234) |
| `/192.168.1.11:8080/DCIM` | the same, on a custom port |
| `"/Pixel (192.168.1.11)/DCIM"` | a phone as shown in the discovery menu |
| `~/backup`, `./192.168.1.11` | a folder on this computer |

A source folder's **contents** are copied into the destination folder; a single source
file keeps its name. Nothing is ever deleted from the destination. Phone paths are relative
to internal storage; use `--source-storage` or `--destination-storage` to pick an SD card,
and `phonecp storage-info` to list a phone's storage.

## How it works

- **Sessions.** are stored in
  `~/.local/state/phonecp` (or `$XDG_STATE_HOME/phonecp`, or `--state-dir`). Each finished
  file is recorded immediately. Rerunning the same source and destination resumes the
  saved session, and only a file that was cut off mid-transfer starts over. Once a session
  completes, the next run starts a fresh one; use `--session-name` to keep several apart.
- **Existing files.** `--on-conflict ask|skip|replace|fail` decides what happens to files
  that already exist at the destination. Replaced phone files go to the app's trash.
- **Free space.** Before each batch, phonecp checks free space on the destination and keeps
  256 MiB spare. When files are left over, it offers to recheck, or exits so you can resume later.
- **Limits.** Files are matched by path, not compared by content. Files added to the source
  after a session starts wait for the next session. Symlinks, special files and non-UTF-8
  names are rejected.

Run `phonecp --help` or `phonecp copy --help` for all options.
Errors include recovery guidance; add `--verbose` for the full technical report.

## License

MIT
