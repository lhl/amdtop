# Memory

## GPU

- **VRAM**: dedicated GPU memory. On APUs, system RAM reserved in the BIOS.
- **GTT**: system RAM the GPU can use, allocated on demand.

Totals match `mem_info_vram_total` and `mem_info_gtt_total` in sysfs.

| Device | Gauges |
|---|---|
| Discrete GPU | `MEM` (VRAM) |
| APU, up to 1 GiB VRAM | `MEM` (VRAM + GTT) |
| APU, over 1 GiB VRAM | `VRAM` and `GTT` (graph shows the fuller) |

Per-process VRAM and GTT can add up to more than these gauges: shared buffers
are counted once for each process using them. Without root, other users'
processes may be missing.

## Pressure and swap

- **avail**: RAM free for new use without swapping (`MemAvailable`).
- **pressure** (`PSI10` when narrow): share of the last 10 seconds in which
  at least one task was stalled waiting for memory. From `some avg10` in
  `/proc/pressure/memory`.
- **swap in/out**: pages moving now. Swap can be full and idle.
- **zram**: compressed swap in RAM. The size shown is the RAM it occupies. Swap
  rates include zram, so they are not disk I/O.

## Processes

`m` switches to the memory columns:

- **RSS**: resident memory. **SWAP**: memory swapped out.
- **ΔRSS60**, **ΔGTT60**: change over about 60 seconds, `—` until there is enough
  history. RSS also grows when pages return from swap.

RSS, VRAM and GTT can overlap. Do not add them together.
