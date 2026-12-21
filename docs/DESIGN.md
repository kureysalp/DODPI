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

## Rules

* No kernel driver, no proxy settings, no adapter DNS changes, no hosts file.
* Listen on loopback only. Forward only names in `DISCORD_DOMAINS`, only to
  public addresses.
* DNS policy exists only while the service runs. It is written as volatile
  registry keys, so a crash or power cut cannot outlive a reboot.
* The service runs as LocalSystem, so its executable and log live in
  `%ProgramFiles%\DODPI`, which normal users cannot write to.

## Crates

| Crate | Contents |
| --- | --- |
| `core` | DNS responder, DoH resolver, ClientHello parsing and fragmentation, relay. Cross-platform. |
| `control` | Service control, NRPT, install, elevation. The interface uses only the `Controller` trait. |
| `service` | `dodpi-service`: the service itself and a small command line. |
| `gui` | `dodpi`: the window. |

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
