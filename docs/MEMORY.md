# GPU memory

- **VRAM**: dedicated GPU memory. On APUs, system RAM reserved in the BIOS.
- **GTT**: system RAM the GPU can use, allocated on demand.

| Device | Gauges |
|---|---|
| Discrete GPU | `MEM` (VRAM) |
| APU, up to 1 GiB VRAM | `MEM` (VRAM + GTT) |
| APU, over 1 GiB VRAM | `VRAM` and `GTT`; the graph and collapsed view show the fuller one |
