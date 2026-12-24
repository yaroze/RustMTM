# Security policy

RustMTM's service runs as root, sets the fans and can end processes, so
security issues are taken seriously.

## Reporting a vulnerability

Please **do not** open a public issue. Report privately through
[GitHub security advisories](https://github.com/yaroze/RustMTM/security/advisories/new).
Include steps to reproduce, the commit you built and your Mac's model.

RustMTM is made from [RustWTM](https://github.com/RustWTM/RustWTM). If the
issue is in RustWTM too, say so, and report it to its authors as their own
security policy asks.

## Supported versions

Only the latest commit on `main` receives fixes.

## Who may do what

The service listens on `/var/run/rustmtm.sock`. The kernel tells it which
account is at the other end, and clients check that root serves the socket.

| Who | What |
|---|---|
| Any account on the Mac | Read: running processes and their load, sensors, history, events and the configuration |
| An account that may administer the Mac | Also set the fans, without a password |
| Root | Also end or limit processes, change the configuration and set up Telegram |

- An account can hold 12 connections of 32, and some are kept for root.
- Command lines and environment variables of other accounts' processes are
  not given out.

## Fans

- A fan can be set between its own minimum speed (at least 30% of its highest)
  and full speed. Its limits are never changed.
- Every setting ends after 8 seconds unless the service renews it, and before
  sleep. Then macOS drives the fan again.
- At 105 °C, or when the chip's temperature cannot be read, fans that RustMTM
  holds run at full speed. The chip's own protection does not depend on it.

## Files

- The service, `mtm`, the configuration and the history belong to root, and
  nobody else can change them. The service does not install from a folder that
  others can change, and sets aside a data folder that is not root's alone.
- Everyone can read the configuration, logs and history. Only root can read
  `telegram.toml`, which holds the bot's token.
- `scripts/install-macos.sh` installs as root what it has just built in
  `target/`, which belongs to you: a program that already runs as you could
  change it in between.

## Automation and network

- The install script's configuration turns all automation off.
- Telegram is off until root sets it up. Standard builds only report; they do
  not take commands that change anything.
- The MCP server in `mtm` runs with the rights of whoever starts it. Its
  control tools need `--allow-control`.

The other files in `docs/` describe RustWTM on Windows.
