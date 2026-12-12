# Nookery

Nookery keeps your Windows desktop tidy. It gathers desktop icons into nooks: small panels on
the desktop that you can name, move, roll up and restyle. Your files stay where they are.
Nookery only changes which icons the desktop shows and where. It works offline. The only
thing it fetches is a once-a-day check for updates, which you can turn off.

![A nook on the desktop](docs/nook.png)

## System requirements

- Windows 10 or Windows 11, 64-bit (x64)
- No administrator rights needed: Nookery installs just for you

## Install

1. Download `Nookery-Setup-<version>.exe` from the
   [Releases](https://github.com/kynforge/nookery/releases) page.
2. Run it. The setup file isn't signed yet, so Windows SmartScreen may say it protected
   your PC. Choose **More info**, then **Run anyway**.
3. Choose **Install**. It takes about a second, and you can open Nookery from the last
   screen.

![Nookery Setup](docs/setup.png)

Each release lists its setup file's SHA-256 in `SHA256SUMS.txt`, so you can check your
download.

Nookery updates itself: it checks once a day, downloads a new version in the background,
and installs it the next time Nookery restarts. To turn this off, open Nookery's settings
and go to **About**.

## Uninstall

Open **Settings > Apps > Installed apps**, find Nookery, and choose **Uninstall**. Nookery
first puts every icon back on your desktop, then removes itself. You can also choose to
remove its settings.

## Build from source

You need Rust (the version is pinned in `rust-toolchain.toml`) and the Visual Studio Build
Tools with the Windows SDK.

```
cargo build --release
cargo test --workspace
```

The release build writes `target\release\nookery.exe` and `target\release\nookery-ui.exe`.
To build the setup file, run `tools\pack.ps1 -Version <version>` with `<version>` set to
the version in `Cargo.toml`. It runs the tests, then writes the setup file, the update feed
and the checksums to `dist\<version>\`.

A debug build runs only when `NOOKERY_SANDBOX` names a folder for it. It then works on a
test desktop in that folder, never on your real one.

## License

MIT, see LICENSE. Third-party licenses are in THIRD-PARTY-NOTICES.txt.
