# DODPI

Makes Discord reachable where an internet provider blocks it, and leaves all
other traffic alone.

It is inspired by
[GoodbyeDPI-Turkey](https://github.com/cagritaskn/GoodbyeDPI-Turkey), but does
not load a kernel driver, change proxy settings or look at other programs'
connections. Some games refuse to run next to tools that do.

## Using it

Windows 11, 64-bit. Windows 10 should work too but has not been tested.

1. Put `dodpi.exe` and `dodpi-service.exe` in the same folder.
2. Open `dodpi.exe` and press **Start**. Windows asks for administrator
   permission the first time, to install the service. After that, starting and
   stopping needs no permission.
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

The programs are not signed, so Windows SmartScreen may warn about them.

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

`scripts\elevated-smoke.ps1` tests the installed service. It needs administrator
rights, installs DODPI and removes it again.
