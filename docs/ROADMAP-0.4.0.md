# amdtop 0.4.0 roadmap

**Planned for 0.4.0:** capture telemetry without a terminal, tell whether memory
pressure is slowing a workload, and identify which processes are growing.
The commands and keys below are proposals, not part of 0.3.0.

Start with **B** (memory pressure) and **A** (snapshots) so scripts and the TUI
use the same readings. Add **C** (process trends) and **D** (GPU accounting),
then **E** (interactive inspection). Keep amdtop read-only and show GPU clients
by default.

## A. Non-interactive snapshots

| Proposed command | Result |
|---|---|
| `amdtop --print` | Print one human-readable snapshot and exit. |
| `amdtop --json` or `amdtop --print --json` | Emit one versioned JSON object. |
| `amdtop --json --interval 1 --count 60` | Emit 60 newline-delimited JSON objects at one-second intervals. |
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

**Check:** Run with stdout piped and no terminal. Parse every record, verify
counts and units, and check that no terminal escapes or settings writes occur.
Test missing sensors, no GPU, sleeping GPUs and invalid options.

## B. Memory pressure and swap activity

A large swap allocation can sit idle. Show whether pages are moving now and
whether tasks are stalling for memory.

- [ ] Show available RAM (`MemAvailable`), swap-in and swap-out rates, and the
  `some avg10` percentage from `/proc/pressure/memory`. Label the latter as
  10-second memory pressure (PSI, Pressure Stall Information).
- [ ] Convert `pswpin` and `pswpout` deltas from `/proc/vmstat` using the system
  page size and elapsed time. Show the rates separately from swap occupancy.
- [ ] Keep the compact view readable. Put shared, cached and dirty memory and
  `/tmp` and `/dev/shm` usage in expanded output; only show tmpfs usage for
  paths actually backed by tmpfs.

**Check:** Distinguish zero activity from a missing baseline, counter reset or
unavailable PSI. Test swap disabled and a disk-backed `/tmp`.

## C. Per-process memory diagnostics

- [ ] Add a memory view with resident memory (RSS), `VmSwap`, VRAM, GTT and
  signed changes over roughly 60 seconds (`ΔRSS60` and `ΔGTT60`). Keep the
  existing engine view and full PIDs at 80 columns.
- [ ] Track process lifetimes by PID and start time. Track GTT per GPU by PCI
  address. Bound history, discard exited processes and show `—` until a valid
  baseline exists.
- [ ] Read proportional set size (PSS) from `smaps_rollup` only for selected
  or explicitly requested processes. Include peak RSS and I/O counters when
  available.

**Check:** Cover growth, shrinkage, PID reuse, permission failures and a single
process using two GPUs. Count host RSS once in cross-device summaries.

## D. GPU memory not explained by visible clients

- [ ] Compare kernel heap usage with the sum of readable DRM `fdinfo` client
  allocations **per GPU and per pool**. Keep the [existing memory gauges](MEMORY.md).
- [ ] Show the difference before applying search or table filters. Distinguish
  missing data from a measured zero. If client totals exceed heap usage, flag
  a mismatch rather than reporting negative unaccounted memory.

A gap can reflect kernel allocations, inaccessible clients, shared buffers or
sampling time. It does not prove a leak or identify a hidden process. Do not
present RSS + swap + VRAM + GTT as physical RAM usage or reclaimable memory.

**Check:** Use fixtures for partial visibility, overlapping allocations and
multiple GPUs. Filtering a process out of the table must not change the gap.

## E. Process search, selection and inspection

| Proposed key | Action |
|---|---|
| `/` | Search names, PIDs and readable command lines. |
| `p` | Pause or resume sampling while keeping navigation available. |
| `f` | Follow the selected process as rankings change. |
| `i` | Toggle details: owner, command, service or container, memory and I/O. |
| `a` | Switch between GPU clients and all user-space processes. |
| `m` | Switch between engine and memory columns. |
| `Esc` | Close the active overlay or clear the filter before quitting. |

- [ ] Preserve [existing shortcuts](../README.md#keybindings), including `d`
  for reverse sort. Keep search input modal and update `?` help.
- [ ] Follow a process lifetime, not a row number. Release selection on exit
  rather than silently following a reused PID. Avoid extra system-wide process
  scans in the default view.

**Check:** Exercise sorting while following, pause and resume without rate
spikes, unreadable details and resizing at 80×12, 80×24 and 120×48.

## Release checks

- [ ] Run CI on Rust 1.88.0 and stable. Test the schema and rendered tables
  with deterministic fixtures that do not require AMD hardware.
- [ ] Compare live TUI and snapshot readings on an APU and a discrete GPU.
  Verify that sleeping GPUs stay asleep and unavailable readings stay unknown.
- [ ] Update CLI help, README, memory documentation, screenshots and changelog
  before following the [publishing checklist](PUBLISH.md).

Process termination, process grouping, alternate skins and a theme picker are
outside this release. The design draws on
[kamjin3086/halotop at 28eb798](https://github.com/kamjin3086/halotop/tree/28eb798).
Credit the fork and preserve applicable notices when adapting code or tests.
