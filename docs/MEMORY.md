# GPU memory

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
