<p align="center">
  <img src="assets/logo.svg" width="112" height="112" alt="RustMTM">
</p>

<h1 align="center">RustMTM</h1>

<p align="center"><b>A task manager for the Mac that shows the fans and lets you set them.</b></p>

See what your Mac is doing now, go back to the moment it slowed down, and find
which program holds a file or a port. RustMTM only watches until you ask it to
act.

RustMTM is a macOS port of [RustWTM](https://github.com/RustWTM/RustWTM) by
Ersin KOÇ, OXOGNET OÜ and its contributors: see [Credits](#credits).

## Features

- **Temperatures and fans**: set a fan by hand or by a temperature curve, or
  leave it to macOS. The lowest speed you can set is 30%.
- **Processes**: list, tree or grouped by app. Search by name, PID, path or
  command line; end, suspend or change the priority.
- **Performance**: CPU by core, memory, GPU, each disk and network adapter.
- **Live Dock icon**: CPU history, CPU usage, network or disk.
- **Ports and open files**: which program is behind them.
- **Startup, services, installed apps**, disk usage and Docker containers.
- **History**: which programs were busy at a past moment.
- **`mtm`**, a command line tool that is also an MCP server for AI apps.
- 27 languages.

## Install

There is no download yet: build it from this repository, with
[Rust](https://rustup.rs) and Apple's command line tools installed.

```sh
scripts/install-macos.sh
```

Run it as yourself. It asks for an administrator's password, because the
service that sets the fans runs as root. The first install turns all
automation off.

| What | Where |
|---|---|
| The app | `/Applications/RustMTM.app` |
| The service and `mtm` | `/Library/PrivilegedHelperTools/RustMTM/` |
| What starts the service | `/Library/LaunchDaemons/RustMTM.plist` |
| Configuration, logs and history | `/Library/Application Support/RustMTM/` |

`scripts/install-macos.sh --uninstall` removes it and keeps the last folder.
`scripts/install-macos.sh --build-only` only makes `target/macos/RustMTM.app`.

Tried on an M1 MacBook Pro so far.

## Command line

```sh
/Library/PrivilegedHelperTools/RustMTM/mtm sensors
/Library/PrivilegedHelperTools/RustMTM/mtm list --sort mem -n 20
/Library/PrivilegedHelperTools/RustMTM/mtm ports --known
/Library/PrivilegedHelperTools/RustMTM/mtm --help
```

## Development

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

The crates and the programs cargo builds keep RustWTM's names (`wtm-core`,
`rustwtm`), and its source files are still here, which makes it easier to
follow its changes. The install script gives the programs their own names. The
Mac's files are in `crates/*/src/macos/`. The other files in `docs/` describe
RustWTM.

## Credits

RustMTM is a macOS port of **[RustWTM](https://github.com/RustWTM/RustWTM)**
0.43.0, and most of its code is theirs:

- **Ersin KOÇ**, its author and the holder of its copyright
- **OXOGNET OÜ**, which maintains it ([rustwtm.com](https://rustwtm.com))
- its other contributors: syumari, tycon, 石蕴杰, Phatdeptraiqua0807,
  Lib-LOCALE and K3V1991

Their commits are in this repository's history. RustMTM is an independent
project, not made or endorsed by them: please do not report its problems to
them.

`vendor/accesskit_macos` is [AccessKit](https://github.com/AccessKit/accesskit)'s
macOS adapter, by the AccessKit authors, with [one change](vendor/accesskit_macos/CHANGED.md),
under the [Apache License 2.0](vendor/accesskit_macos/LICENSE-APACHE).

## License

[MIT](LICENSE), as RustWTM.

- Copyright (c) 2026 Ersin KOÇ: RustWTM
- Copyright (c) 2026 yaroze: only the changes for macOS
