# GPU memory

| Pool | What it is |
|---|---|
| VRAM | Dedicated GPU memory. On an APU, the part of system RAM reserved by the BIOS, which Linux does not count as system memory. |
| GTT | System RAM the GPU can map. Allocated on demand; the total is a limit, not a reservation. |
| System RAM | Memory available to Linux. GTT in use comes out of this. |

## GPU section

| Device | Gauges |
|---|---|
| Discrete GPU | `MEM`: VRAM |
| APU, up to 1 GiB of VRAM | `MEM`: VRAM + GTT |
| APU, more than 1 GiB of VRAM | `VRAM` and `GTT` |

With separate gauges, the memory graph and the collapsed view show whichever
pool is fullest.

## Process table

`MEM` is resident system memory (`VmRSS`). `VRAM` and `GTT` are the process's
GPU allocations from DRM fdinfo. GTT is not necessarily included in `MEM`.
