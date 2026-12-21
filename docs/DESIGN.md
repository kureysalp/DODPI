# Design

## Goal

Reach Discord where an ISP blocks it, without affecting anything else on the
machine. Tools built on GoodbyeDPI load the WinDivert kernel driver and see
every packet; some games refuse to run next to them. Restricting such a tool to
Discord traffic would still load the driver, so DODPI does not use one.

## What the block looks like

Measured on a Turkish connection:

| Test | Result |
| --- | --- |
| System DNS for `discord.com` | block page address |
| DNS over HTTPS for `discord.com` | real addresses |
| Real address, SNI `discord.com` | connection reset |
| Same address, other SNI | works |
| ClientHello cut inside the SNI, two TCP segments | connection reset |
| ClientHello cut after byte 1, two TCP segments | works |
| ClientHello cut into two TLS records | works |
| First segment sent with TTL 1 | connection reset |

So there are two blocks to pass: forged DNS and SNI inspection.

## How it works

```
Discord / browser
   | DNS query for *.discord.com        (Windows sends only these names to us)
   v
DNS responder  127.77.0.1:53   -> "127.77.0.1"
   | TLS connection
   v
Relay          127.77.0.1:443  -> reads SNI, checks it is a Discord name,
   |                              resolves the real address over DoH,
   |                              sends the ClientHello in fragments
   v
Discord servers
```

* Windows' Name Resolution Policy Table (NRPT) routes DNS by domain suffix. Only
  the names in `DISCORD_DOMAINS` reach DODPI; every other lookup and connection
  takes its usual path and never passes through the program.
* The relay never decrypts anything. TLS stays end to end with Discord.
* Voice audio is UDP to addresses Discord hands out, so it goes direct. Voice
  signalling (`*.discord.media`) goes through the relay.

### Getting past SNI inspection

The ClientHello is cut two letters into the registrable domain
(`gateway.di` + `scord.gg`). A one-letter cut is not safe: the length byte of the
next TLS record can happen to be the missing letter.

Three ways of sending it are tried in order: two TLS records in one write, two
records in separate TCP segments, one record whose first byte travels alone. The
relay still holds the ClientHello until the server's first byte, so a failed
attempt is repeated without the client noticing. The one that worked is tried
first next time.

A server may ask for a second ClientHello (HelloRetryRequest). It repeats the
name and is inspected too, so it is fragmented as well.

## Rules

* No kernel driver, no proxy settings, no adapter DNS changes, no hosts file.
* Listen on loopback only. Forward only names in `DISCORD_DOMAINS`, only to
  public addresses.
* DNS policy exists only while the service runs. It is written as volatile
  registry keys, so a crash or power cut cannot outlive a reboot.
* The service runs as LocalSystem, so its executable and log live in
  `%ProgramFiles%\DODPI`, which normal users cannot write to.

## Known limits

* Browsers with their own secure DNS skip Windows' DNS policy, and so DODPI.
* Plain `http://` links to Discord names fail while the service runs; only TLS
  ports are relayed.
* With Windows Fast Startup, "Shut down" hibernates services instead of stopping
  them, so a running service is still running after the next start, whatever the
  autostart setting. "Restart" is a real restart.
* If the service dies and Windows cannot restart it, for example because an
  antivirus removed the program, the DNS policy stays until the next restart of
  the PC and Discord names do not resolve. Pressing Start repairs it, and so does
  `dodpi-service uninstall`.
* Discord's upload storage (`storage.googleapis.com`) is a Google address and is
  deliberately left alone.

## Crates

| Crate | Contents |
| --- | --- |
| `core` | DNS responder, DoH resolver, ClientHello parsing and fragmentation, relay. Cross-platform. |
| `control` | Service control, NRPT, install, elevation. The interface uses only the `Controller` trait. |
| `service` | `dodpi-service`: the service itself and a small command line. |
| `gui` | `dodpi`: the window. |

In a release, `dodpi.exe` contains `dodpi-service.exe`. To install, it unpacks
that into a new temporary folder and runs it as administrator. The file is held
open meanwhile, so that no other program can swap it. In a normal build the two
programs are separate and have to be in the same folder.

## `dodpi-service` commands

| Command | Needs admin | Effect |
| --- | --- | --- |
| `run [--dns ADDR:PORT] [--relay-ip IP] [--relay-ports P,P]` | no | Run the engine in the foreground, without touching DNS policy |
| `status` | no | Print state and autostart |
| `install [--autostart on\|off] [--start]` | yes | Copy to Program Files and register; updates an existing install |
| `uninstall` | yes | Stop, remove DNS policy, unregister, delete files |
| `start` / `stop` | once installed, no | Control the service |
| `autostart on\|off` | yes | Change the start type |
| `service` | - | Entry point for the Windows service manager |
