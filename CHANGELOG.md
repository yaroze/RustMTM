# Changelog

All notable changes to RustMTM are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

RustMTM is made from RustWTM 0.43.0 and starts at its version number. What
changed before is in [RustWTM's changelog](docs/rustwtm-changelog.md).

## [Unreleased]

### Added

- **Devices and health** shows this Mac's battery, disks and network adapters:
  Apple's battery condition and maximum capacity, the disk's own health log and
  the connection of each adapter. No administrator rights are needed, and what
  a Mac does not report is left out.

### Removed

- What never worked on a Mac: disconnecting and signing out accounts, messages
  to other accounts, the Manual startup type, wait chain analysis, memory
  dumps, thread start addresses, the global shortcut, the files being read and
  written, and seven process columns that were always empty.

### Security

- One account can no longer take every connection to the service and keep the
  others out, a client that connects and says nothing is dropped after five
  seconds, and refused connections no longer fill the log.
- Requests to the service may be at most 1 MB.

### Fixed

- **M3 Macs**: the temperatures of the performance cores and the GPU are shown,
  and count for running the fans at full speed when the chip gets too hot.
- Fans set by hand or by a curve also run at full speed when the chip's
  temperature cannot be read.

## [0.43.0] - 2026-12-23

The first version for the Mac.

### Added

- **Sensors and fans**: temperatures, power and fan speeds. With the service
  installed, an administrator can set the fans by hand or by a temperature
  curve, and give them back to macOS.
- **Processes, performance, disks, network and ports**: what is busy now, and
  which program holds a file or a port.
- **Startup, services and installed apps**: launch agents and daemons, and the
  apps in the Applications folders.
- **Live Dock icon**: CPU history, CPU usage, network or disk, chosen in
  Settings or in the Dock's menu.
- **App history and events**, recorded by the service.
- **Command line and MCP server**: `mtm`, for the terminal and for AI apps.
- **Install script**: `scripts/install-macos.sh` builds and installs it.
