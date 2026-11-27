<p align="center"><img src="assets/logo-1024.png" width="112" alt="Combinet logo"></p>

<h1 align="center">Combinet</h1>

<p align="center">
  <b>Combine every internet connection on your PC into one.</b><br>
  Wi-Fi + Ethernet + phone tethering + mobile broadband, used together, with automatic failover.
</p>

<p align="center">
  <a href="https://github.com/SSujitX/combinet/releases/latest"><img alt="Release" src="https://img.shields.io/github/v/release/SSujitX/combinet?label=release&color=4f46e5"></a>
  <a href="https://github.com/SSujitX/combinet/actions/workflows/build.yml"><img alt="Build" src="https://github.com/SSujitX/combinet/actions/workflows/build.yml/badge.svg"></a>
  <a href="https://github.com/SSujitX/combinet/actions/workflows/release.yml"><img alt="Release workflow" src="https://github.com/SSujitX/combinet/actions/workflows/release.yml/badge.svg"></a>
  <img alt="Platform" src="https://img.shields.io/badge/platform-Windows%2010%2F11-0078d4">
  <img alt="Relay" src="https://img.shields.io/badge/relay-Linux-f59e0b">
  <img alt="Rust" src="https://img.shields.io/badge/rust-2024-b7410e">
  <img alt="UI" src="https://img.shields.io/badge/UI-GPUI%20Kit-14b8a6">
  <a href="LICENSE"><img alt="License" src="https://img.shields.io/badge/license-MIT-22c55e"></a>
</p>

---

## What it does

Plug in a phone over USB, join a Wi-Fi network and keep your Ethernet cable in.
Combinet uses all of them at the same time and keeps you online when one drops.

It has three modes. Pick one in the app:

| Mode | What uses it | Speed from one download | Needs |
| --- | --- | --- | --- |
| **Browsers** | Apps that follow Windows proxy settings (browsers, most apps) | One link per connection; many connections spread over all links | Nothing |
| **Every app** | Every app on the PC, games included | One link per connection; many connections spread over all links | Administrator |
| **Bonded** | Every app, like one normal internet connection | **All links at once, even for a single download, stream or call** | Administrator + your relay server |

Every mode fails over: if a link stops reaching the internet it is skipped
within seconds, and new traffic uses the links that still work.

## Why bonding needs a relay server

A single TCP connection belongs to one IP address, so a website can't receive
half of a download over Wi-Fi and half over 4G. Download managers like
[Plexo](https://github.com/anmolkapil/plexo) get around this only for their own
files, by splitting each file into byte ranges. To make **everything** faster,
something on the internet side has to put the pieces back together. That is
the relay (Speedify does the same thing with its own servers):

```
 Your PC                                  Your relay (VPS)             Internet
┌──────────────────────┐   Wi-Fi  ───►  ┌──────────────────────┐
│ apps → Combinet      │   Ethernet ──► │ decrypt, reorder,    │ ──one IP──► websites,
│ adapter → encrypt,   │   Phone  ───►  │ send via NAT         │             games, calls
│ split across links   │  ◄── replies split across all links ──┘
└──────────────────────┘
```

- Each IP packet is encrypted (XChaCha20-Poly1305 with a key only you have) and
  sent over whichever link has room. Faster links get a bigger share, measured
  continuously from probe feedback.
- The relay puts packets back in order and sends them out from its single IP.
  Replies are spread across your links the same way.
- A link that stops answering is dropped from the mix within about 3 seconds.

Measured in the Docker test (`tests/bonding`), each link capped at 5 Mbit/s,
**one** download connection:

| Setup | Speed |
| --- | --- |
| One link through the relay | 2.9 Mbit/s |
| Two links bonded | **6.0 Mbit/s** |
| One link pulled mid-download | download kept going |

## Install

1. Download **`Combinet-vX.Y.Z-setup-x64.exe`** from the
   [latest release](https://github.com/SSujitX/combinet/releases/latest) and run
   it. It installs to Program Files with a Start menu entry and an uninstaller.
   Prefer no install? **`Combinet-vX.Y.Z-portable-x64.exe`** is a single file.
2. Open Combinet, connect your internet sources (Wi-Fi, Ethernet, USB tethering), pick
   a mode and switch it on.
3. For **Every app** or **Bonded**, click **Restart as administrator** when the app asks.

### Set up a relay for Bonded mode

You need a small Linux VPS (any $5/month Ubuntu/Debian x86_64 server close to
you, e.g. OVHcloud, Vultr, Hetzner). On the server:

```sh
curl -fsSL https://github.com/SSujitX/combinet/releases/latest/download/install-relay.sh | sudo sh
```

It installs `combinet-relay` as a systemd service, opens UDP 51877 in `ufw`,
and prints the **server address and key**. In Combinet choose
**Bonded → Relay settings…**, paste both and switch on.

Or with Docker:

```sh
docker build -f deploy/relay/Dockerfile -t combinet-relay .
docker run -d --name combinet-relay --restart unless-stopped \
  --cap-add NET_ADMIN --device /dev/net/tun --sysctl net.ipv4.ip_forward=1 \
  -p 51877:51877/udp -e COMBINET_KEY=$(docker run --rm combinet-relay genkey) combinet-relay
```

Open UDP port 51877 in your provider's firewall too.

## Features

- **Connections list:** finds Wi-Fi (with network name and signal), Ethernet,
  USB-tethered phones and mobile broadband. Live speed, latency and an on/off
  switch for each.
- **Health checks** through every link every 3 s, plus instant failover.
- **Speed test** against OVHcloud (Mumbai, Singapore, Sydney, France, Canada,
  USA) and Vultr (Mumbai, Delhi, Bangalore, Singapore, Tokyo, Frankfurt,
  London, Los Angeles). Test one link, several or all together.
- **System tray:** closing the window keeps Combinet running next to the
  clock; click the icon to open it, or use its menu to switch on/off or quit.
- **Settings:** start with Windows, start minimized, always run as administrator
  (through a scheduled task, so no UAC prompt at sign-in), and turn on automatically.
  Only one copy runs; opening it again brings the window back.
- **Safe system changes:** the proxy settings and the virtual adapter are
  undone when you switch off or close the app, and after a crash.
- Single portable `.exe` built with [GPUI Kit](https://gpui-kit.com).

## Windows Defender and SmartScreen

Combinet does things security tools watch closely: it adds a network adapter,
changes proxy settings and creates a sign-in task. Releases are built to look
trustworthy to Windows:

- The installer puts Combinet in Program Files and ships `wintun.dll` (signed
  by WireGuard LLC) as its own file instead of unpacking it at run time.
- Every exe carries version information and the Combinet icon.
- **Code signing:** add a code-signing certificate as the repository secrets
  `SIGN_PFX_BASE64` (base64 of the `.pfx`) and `SIGN_PFX_PASSWORD`, and the
  release workflow signs the app, the CLI and the installer with a timestamp.
  Unsigned builds show SmartScreen's "Windows protected your PC" until enough
  people have downloaded them. Choose **More info → Run anyway**.
- If Defender flags a release, report it as a false positive at
  <https://www.microsoft.com/wdsi/filesubmission> (choose "Software developer").

## Limits

- Bonded mode carries IPv4. IPv6 traffic keeps using your normal connection.
- Bonded speed can't exceed what the relay's own connection can carry.
- One PC per relay key.
- In Browsers and Every app modes a single connection still uses one link (it
  moves to another link if that one drops).

## How it's built

| Crate | Purpose |
| --- | --- |
| [`combinet-core`](crates/combinet-core) | Link discovery and health checks, link selection, HTTP/SOCKS5 proxy, Every-app capture (Wintun + [ipstack](https://crates.io/crates/ipstack)), speed test, Windows proxy settings |
| [`combinet-tunnel`](crates/combinet-tunnel) | Bonding protocol (encryption, reordering, weighted multi-path scheduling), virtual adapter, bonding client, relay server |
| [`combinet-app`](crates/combinet-app) | The desktop app (GPUI Kit) |
| [`combinet-relay`](crates/combinet-relay) | Relay server binary for Linux (`serve`, `genkey`, and a Linux test `client`) |
| [`combinet-cli`](crates/combinet-cli) | Headless proxy and speed test, for testing |

Each socket is pinned to its link with `IP_UNICAST_IF` (Windows) or
`SO_BINDTODEVICE` (Linux), so traffic really leaves through Wi-Fi, Ethernet or
the phone instead of following the routing table.

## Development

```powershell
cargo run -p combinet-app                     # debug GUI (GNU or MSVC toolchain)
cargo test -p combinet-core -p combinet-tunnel
cargo run -p combinet-cli -- --servers        # list speed test servers
cargo run -p combinet-cli -- --speedtest 1    # test OVHcloud Singapore
```

Release builds precompile GPUI's shaders with `fxc.exe` from the Windows SDK,
so they need MSVC + the SDK (GitHub Actions has both). `scripts/fetch-wintun.ps1`
downloads the signed `wintun.dll` that gets built into the exe.

Bonding end-to-end test (needs Docker):

```sh
docker compose -f tests/bonding/compose.yml up -d --build
docker compose -f tests/bonding/compose.yml exec client sh /test/run.sh
docker compose -f tests/bonding/compose.yml down
```

## Versioning and releases

The version lives in one file, [`VERSION`](VERSION). `scripts/version.py`
keeps `Cargo.toml` and `Cargo.lock` in step:

```sh
python scripts/version.py show
python scripts/version.py bump patch    # or minor / major
python scripts/version.py check
```

To release: **Actions → Release → Run workflow** and pick `patch`, `minor`,
`major` or `current`. The workflow bumps `VERSION`, commits, tags `vX.Y.Z`,
builds the Windows app and the Linux relay, and publishes a GitHub Release with
notes grouped by commit type (`feat`, `fix`, …) and `SHA256SUMS`.

## Credits

- [Wintun](https://www.wintun.net/) by the WireGuard project (virtual adapter driver)
- [GPUI Kit](https://gpui-kit.com) by Longbridge (UI)
- [Plexo](https://github.com/anmolkapil/plexo), whose per-adapter socket pinning inspired the link handling

## License

[MIT](LICENSE)
