# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- Print a snapshot with `--print`, or one or more as JSON with `--json`.
- Show available RAM, zram usage, memory pressure, and swap-in/out rates.
- Show all processes with `a`.
- Show per-process swap and 60-second memory changes with `m`.

### Changed

- Dim labels in the CPU section and color temperature, load, and memory by
  severity.
- Exit with status 2 for invalid options.

### Fixed

- Remove processes as soon as they close the GPU or NPU, instead of showing
  zero memory for up to five seconds.
- Show memory and load as `—` when they cannot be read.

## [0.3.1] - 2026-12-30

### Added

- Show the version and project URL in the `?` help.

## [0.3.0] - 2026-12-30

### Added

- Sort the process table with `s`/`S` and reverse the order with `d`.
- Scroll the process table with the arrow, page, and `j`/`k` keys.
- Show all keybindings with `?`.
- Toggle between the theme and terminal background with `g`.
- Show system fan speed in the CPU section.
- Show NPU clock and power.

### Fixed

- Keep device information visible on small terminals.
- Keep running when settings cannot be saved or a GPU cannot be opened.
- Show full PIDs and values in narrow terminals.
- Keep settings changed by another running instance.
- Show GPU utilization as `N/A` instead of 0%, and CPU frequency as `—` instead
  of 0.00 GHz, when unavailable.
- Label CPU cores by ID when some are offline.
- Include VRAM in APU memory usage, with separate VRAM and GTT gauges on APUs
  with more than 1 GiB of VRAM.
- Fix GPU utilization stuck at 0% on the Steam Deck.
- Fix NPU utilization stuck at 0% with the in-tree `amdxdna` driver.
- Show per-context NPU% as `N/A` when the driver does not report it.

## [0.2.6] - 2026-07-23

### Added

- Allow quitting with `Ctrl+C` in addition to `q` and `Esc`.
- Show each GPU's maximum PCIe link generation and width beside its PCI BDF
  when available.
- Add an XDNA NPU telemetry and workload guide covering fdinfo compatibility,
  matched driver/XRT builds, runtime setup, validation, and troubleshooting.
- Add a hidden `r` shortcut to rediscover devices after hotplug while retaining
  sparklines for unchanged GPUs.

### Changed

- Simplify the GPU sensor row to show power first, followed by labeled edge and
  memory temperatures, while omitting unavailable values.

### Fixed

- Fall back to input power on GPUs that do not expose average power.
- Keep runtime-suspended GPUs visible as sleeping, preserve their PCI-order
  indices, and initialize telemetry in place when another workload wakes them.
- Allow for delayed AUR package-page/RPC indexing after a successful packaging
  push, avoiding false publication failures during normal index convergence.

## [0.2.5] - 2026-07-20

### Added

- Bundle 41 native TOML themes with semantic CPU, GPU, memory, NPU, process,
  telemetry, border, and positioned-gradient roles, without requiring btop.
- Show adaptive GPU memory-controller utilization and SoC DRAM throughput,
  combining both when the hardware exposes both metrics.
- Refresh the canonical screenshot at 120×48 with Tokyo Night, real Ghostty
  terminal-graphics rendering, and a bounded synthetic GPU activity sweep.

### Changed

- Make `tokyo-night` the default theme for new installations.
- Relicense amdtop from MIT to Apache-2.0 and record bundled theme provenance
  and original palette sources in `THIRD_PARTY.md`.
- Add the published AUR package as an Arch installation option, with a sibling
  packaging repository, maintainer runbook, and `scripts/update-aur.sh` helper
  supporting reviewed interactive or explicitly authorized agent updates after
  each verified crates.io release.

## [0.2.4] - 2026-07-20

### Added

- Show resident system memory as `MEM` alongside per-process VRAM/GTT usage.
- Add a reproducible screenshot generator with configurable terminal geometry,
  fonts, cell dimensions, representative CPU load, and frame selection.

## [0.2.3] - 2026-07-19

### Added

- Add a maintainer publishing checklist and a GitHub Actions OIDC workflow for
  tokenless crates.io releases.

### Changed

- Refresh the README screenshot with representative variable CPU and dual-GPU
  load, including live GPU process telemetry.

### Fixed

- Refresh GPU process indexes periodically so applications started or restarted
  after amdtop launches appear in the process table.

## [0.2.2] - 2026-07-19

### Changed

- Sort physical GPUs by PCI BDF so amdtop numbering is deterministic and
  agrees with `rocm-smi`/`rocminfo` physical ordering.
- Document the distinction between system-wide GPU indices and
  `HIP_VISIBLE_DEVICES`/`ROCR_VISIBLE_DEVICES` process-local mappings.
- Pin `libamdgpu_top` to the reviewed 0.11.5 release so backend behavior cannot
  change without an amdtop update.

### Fixed

- Keep discrete-GPU device handles open by default to prevent utilization,
  clocks, and sensors from becoming stuck at idle after low-power transitions
  or system sleep. Set `AGT_NO_DROP=0` to restore runtime D3Hot behavior.
- Fall back to the driver's default power limit when it reports a zero current
  cap, rather than displaying `0W`.
- Refresh the screenshot with corrected GPU ordering and live sensors for both
  test GPUs.

## [0.2.1] - 2026-07-19

### Added

- Added `--help` and `--version` command-line options.
- Added unit and integration coverage for configuration, telemetry parsers,
  sampling, gauges, history graphs, themes, layout helpers, and CLI behavior.
- Added crates.io package metadata and documented the amdtop state path.

### Changed

- Declared Rust 1.88 as the minimum supported toolchain.
- Moved the hardware smoke utility to a Cargo example so installation produces
  only the `amdtop` executable.
- Split TUI rendering into focused CPU, GPU, NPU, and process modules.
- Simplified GPU memory selection, cached parsed theme colors, and used a ring
  buffer for telemetry history.
- Applied rustfmt and removed dead code and Clippy warnings throughout.

### Fixed

- Honor `XDG_CONFIG_HOME` for persisted UI state and write state atomically.
- Use real elapsed time for telemetry samples instead of resampling on every
  keypress.
- Restore terminal state reliably after setup errors, runtime errors, or panics.
- Correct Linux CPU accounting for `guest_nice` time and reject malformed
  `/proc/stat` samples.
- Correct xterm indexed-color conversion and strict decimal theme parsing.
- Clamp memory percentages, handle zero-sized GPU memory pools, and ignore zero
  GPU power caps.
- Use conventional disclosure indicators for collapsed and expanded sections.
- Refresh the README screenshot and all release documentation for amdtop.

## [0.2.0] - 2026-07-19

### Changed

- Renamed the project, Cargo package, executable, configuration directory, and
  UI title to `amdtop`.
- Reframed amdtop as an independent application inspired by the modern TUI
  visual style of nvitop and btop.
- Switched AMD GPU telemetry to the published `libamdgpu_top` crate from
  crates.io instead of an unpinned Git dependency.
- Updated installation, usage, credits, and repository links for the new name.

## [0.1.0] - 2026-06-19

### Added

- Initial btop/nvitop-inspired terminal monitor for AMD systems.
- CPU utilization, per-core history, memory, swap, load, temperature, and power
  monitoring.
- Multi-GPU utilization, memory, sensor, clock, and process monitoring.
- XDNA NPU detection and optional DRM fdinfo telemetry.
- Collapsible sections, persistent UI state, btop theme support, and selectable
  gauge styles.

[Unreleased]: https://github.com/lhl/amdtop/compare/v0.3.1...HEAD
[0.3.1]: https://github.com/lhl/amdtop/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/lhl/amdtop/compare/v0.2.6...v0.3.0
[0.2.6]: https://github.com/lhl/amdtop/compare/v0.2.5...v0.2.6
[0.2.5]: https://github.com/lhl/amdtop/compare/v0.2.4...v0.2.5
[0.2.4]: https://github.com/lhl/amdtop/compare/v0.2.3...v0.2.4
[0.2.3]: https://github.com/lhl/amdtop/compare/v0.2.2...v0.2.3
[0.2.2]: https://github.com/lhl/amdtop/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/lhl/amdtop/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/lhl/amdtop/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/lhl/amdtop/releases/tag/v0.1.0
