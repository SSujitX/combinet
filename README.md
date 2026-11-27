<p align="center"><img src="assets/logo-1024.png" width="128" alt="Combinet logo"></p>

# Combinet

Use all your internet connections at once on Windows: Wi-Fi, Ethernet, a
phone over USB tethering, mobile broadband. If one drops, traffic keeps
flowing over the others. Built in Rust with [GPUI Kit](https://gpui-kit.com).

## How it works

Combinet runs a local proxy on `127.0.0.1:8899` that speaks HTTP and SOCKS5.
When you turn it on, it points Windows' proxy settings at itself, so browsers
and most apps go through it. When you turn it off (or close the app), your
original proxy settings are put back.

- **Every new connection** goes out over the link with the most spare
  capacity. Faster links get more connections.
- **Each link is pinned** to its own adapter with `IP_UNICAST_IF`, so traffic
  really leaves through Wi-Fi, Ethernet or the phone, not just the default route.
- **Health checks** run every 3 seconds against 1.1.1.1 and 8.8.8.8 through
  each link. A link that loses the internet is skipped until it recovers.
- **Failover**: if a link fails while opening a connection, the next link is
  tried straight away. If none work, Windows' normal route is used.

## What it can and cannot do

- Pages, downloads and apps that open several connections use all links
  together. A single connection (one video stream, one big single-connection
  download) still runs over one link, but keeps working if another link drops.
- Apps that ignore Windows proxy settings (most games, some launchers) use
  your normal connection. You can point apps that support SOCKS5 at
  `127.0.0.1:8899` yourself.
- UDP (QUIC, games, calls) is not combined. Browsers fall back to TCP when a
  proxy is set.
- Combining a single stream across links needs a relay server (a VPS) and a
  virtual network adapter. That is a later step.

## Project layout

| Crate | What it is |
| --- | --- |
| `crates/combinet-core` | Adapter discovery, health checks, link selection, the HTTP/SOCKS5 proxy and Windows proxy settings |
| `crates/combinet-app` | The GPUI Kit desktop app (`Combinet.exe`) |
| `crates/combinet-cli` | Headless version for testing (`combinet-cli.exe`) |

## Building

The exe is built by GitHub Actions on every push to `main`
(`.github/workflows/build.yml`), so you don't need Visual Studio locally.
Download it from the run's **Artifacts**, or push a tag like `v0.1.0` to
publish a release with a zip.

Locally, the Rust GNU toolchain builds debug versions without Visual Studio:

```powershell
cargo run -p combinet-app                  # debug GUI
cargo run -p combinet-cli -- --port 8899   # headless, for testing
curl -x http://127.0.0.1:8899 https://example.com
```

Release builds precompile GPUI's shaders with `fxc.exe`, which comes with the
Windows SDK, so `cargo build --release -p combinet-app` needs the SDK installed
(GitHub Actions has it).

Settings are stored in `%APPDATA%\Combinet\settings.json`.
