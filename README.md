# DODPI

**English** | [Türkçe](README.tr.md)

Makes Discord reachable where an internet provider blocks it, and leaves all
other traffic alone.

It is inspired by
[GoodbyeDPI-Turkey](https://github.com/cagritaskn/GoodbyeDPI-Turkey), but does
not load a kernel driver, change proxy settings or look at other programs'
connections. Some games refuse to run next to tools that do.

## Using it

Windows 11, 64-bit. Windows 10 should work too but has not been tested.

1. Download `dodpi.exe` from the
   [latest release](https://github.com/kureysalp/DODPI/releases/latest). It is
   the only file you need.
2. Open it and press **Start**. Windows asks for administrator permission the
   first time, to install the service. After that, starting and stopping needs no
   permission.
3. Restart Discord if it was already open.
4. If you use Discord in a browser, make sure the browser uses Windows' DNS. In
   Chrome: Settings > Privacy and security > Security > Use secure DNS, and
   choose "OS default (when available)" or turn it off. Any other choice there
   goes around DODPI.

| In the window | |
| --- | --- |
| Status | Whether the service is active right now |
| Start / Stop | Turns it on or off. You can close the window; the service keeps running |
| Start with Windows | Starts the service with the PC. Changing it needs administrator permission |

The program is not signed, so Windows SmartScreen may warn about it: "More info",
then "Run anyway". To check the download first, compare the output of
`Get-FileHash dodpi.exe` with `SHA256SUMS.txt` from the same release.

To update, download the new `dodpi.exe`, open it, and press **Stop** and then
**Start**.

DODPI is not made by or connected to Discord.

### Removing it

In a terminal opened as administrator:

```
& "$env:ProgramFiles\DODPI\dodpi-service.exe" uninstall
```

This removes the service, its DNS rule and its files.

## If Discord still does not load

* **In a browser:** check step 4 above, then restart the browser.
* **Start fails because a port is in use:** another program is listening on
  `127.77.0.1`, or on port 443 or 53 of every address.
* **Anything else:** the log is in `C:\Program Files\DODPI\logs`.

## How it works

While the service runs, a Windows DNS rule sends lookups for Discord's domains,
and only those, to a small relay on this PC. The relay finds the real address
over encrypted DNS and forwards the connection with the first message cut into
pieces, so that the provider's filter does not recognise the name. The
connection stays encrypted between Discord and you; the relay cannot read it.
Voice audio goes directly to Discord.

Details, measurements and known limits are in [docs/DESIGN.md](docs/DESIGN.md).

## Building

Needs Rust 1.92 or newer and the Visual C++ build tools.

```
cargo build --release
cargo test --workspace
```

The programs end up in `target\release`. To try the engine without installing
anything: `dodpi-service run`. To try the window without a service:
`cargo run -p dodpi-gui --example mock`.

`scripts\release.ps1` builds the files of a release into `dist`: a `dodpi.exe`
with the service built in, licences and checksums.

`scripts\elevated-smoke.ps1` tests the installed service. It needs administrator
rights, installs DODPI and removes it again.

## Licence

[MIT](LICENSE). The packages built into `dodpi.exe` have their own licences, listed
in `THIRD-PARTY-LICENSES.txt` with each release.

## Disclaimer

**Use DODPI at your own risk.** This project and its owner are not responsible
for banned or suspended accounts, or for any other loss or damage that comes
from using it.

DODPI does not use WinDivert, the network driver of GoodbyeDPI and similar
tools, which players' reports link to anti-cheat detections. It loads no driver
at all and does not touch the traffic of games. That is not a promise that every
game accepts it: anti-cheats do not publish what they look for, and DODPI has
not been tested with them. To be safe, press **Stop** before you play online
games.
