# amdtop 0.4.0 roadmap

**Planned for 0.4.0:** capture telemetry without a terminal, tell whether memory
pressure is slowing a workload, and identify which processes are growing.
The commands and keys below are proposals, not part of 0.3.0.

Start with **B** (memory pressure), then **A** (snapshots) so scripts and the
TUI use the same readings, then **C** (process trends). Keep amdtop read-only
and show GPU clients by default. Search, selection and process details are
planned for [0.5.0](ROADMAP-0.5.0.md).

## A. Non-interactive snapshots

| Proposed command | Result |
|---|---|
| `amdtop --print` | Print one human-readable snapshot and exit. |
| `amdtop --json` | Emit one versioned JSON object. |
| `amdtop --json --interval 1 --count 60` | Emit 60 newline-delimited JSON objects at one-second intervals. |
| `amdtop --json --all` | Include processes that do not use the GPU. |
| `amdtop --json --no-processes` | Omit process records. |
| `amdtop --print --detail` | Include extra process details, including readable command lines. |

- [ ] Sample twice for the first rate calculation. Use actual elapsed time,
  include a timestamp and sampling interval, and keep diagnostics on stderr.
- [ ] Export CPU, memory, swap, fan, GPU, NPU and process readings from the same
  samples as the TUI. Include PCI addresses, separate VRAM and GTT pools,
  bandwidth, sleeping devices and the NPU utilization source.
- [ ] Document `schema_version`, units, exit codes and missing-device behavior.
  Use integer bytes and `null` for unknown values. Omit command lines unless
  explicitly requested: arguments can contain secrets.
- [ ] List every matching process in JSON. Limit only the `--print` table, and
  say how many rows were left out.

**Check:** Run with stdout piped and no terminal. Parse every record, verify
counts and units, and check that no terminal escapes or settings writes occur.
Test missing sensors, no GPU, sleeping GPUs, invalid options and a reader that
closes early (`amdtop --json --interval 1 --count 60 | head -1`).

## B. Memory pressure and swap activity

A large swap allocation can sit idle. Show whether pages are moving now and
whether tasks are stalling for memory.

- [ ] Show available RAM (`MemAvailable`), swap-in and swap-out rates, and the
  `some avg10` percentage from `/proc/pressure/memory`. Label the latter as
  10-second memory pressure (PSI, Pressure Stall Information).
- [ ] Convert `pswpin` and `pswpout` deltas from `/proc/vmstat` using the system
  page size and elapsed time. Show the rates separately from swap occupancy.
- [ ] Label swap as zram, disk or both. For zram, show the RAM it occupies
  (`mem_used_total` in `/sys/block/zram*/mm_stat`). Swap rates include zram
  traffic, so do not label them as disk I/O.
- [ ] Keep the compact view readable. Put shared, cached and dirty memory and
  `/tmp` and `/dev/shm` usage in expanded output; only show tmpfs usage for
  paths actually backed by tmpfs.

**Check:** Distinguish zero activity from a missing baseline, counter reset or
unavailable PSI. Test swap disabled, zram, disk swap, both together and a
disk-backed `/tmp`.

## C. Per-process memory diagnostics

| Proposed key | Action |
|---|---|
| `a` | Switch between GPU clients and all user-space processes. |
| `m` | Switch between engine and memory columns. |

- [ ] Sample CPU% from `/proc/<pid>/stat` in the all-process view. The backend
  reports it only for GPU clients.
- [ ] Add a memory view with resident memory (RSS), `VmSwap`, VRAM, GTT and
  signed changes over roughly 60 seconds (`ΔRSS60` and `ΔGTT60`). Keep the
  existing engine view and full PIDs at 80 columns.
- [ ] Track process lifetimes by PID and start time. Track GTT per GPU by PCI
  address. Bound history, discard exited processes and show `—` until a valid
  baseline exists.
- [ ] Scan all processes only while the all-process view or `--all` is in use.

**Check:** Cover growth, shrinkage, PID reuse, permission failures and a single
process using two GPUs. Count host RSS once in cross-device summaries.

## Release checks

- [ ] Run CI on Rust 1.88.0 and stable. Test the schema and rendered tables
  with deterministic fixtures that do not require AMD hardware.
- [ ] Compare live TUI and snapshot readings on an APU and a discrete GPU.
  Verify that sleeping GPUs stay asleep and unavailable readings stay unknown.
- [ ] Update CLI help, README, memory documentation, screenshots and changelog
  before following the [publishing checklist](PUBLISH.md).
- [ ] Update or remove the roadmap link in the README.

Process termination, process grouping, alternate skins and a theme picker are
outside this release. So is comparing kernel and client GPU memory: shared
buffers make [client totals](MEMORY.md) unreliable. The design draws on
[kamjin3086/halotop at 28eb798](https://github.com/kamjin3086/halotop/tree/28eb798).
Credit the fork and preserve applicable notices when adapting code or tests.
