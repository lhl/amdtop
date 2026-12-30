# Snapshots

`--print` and `--json` read the same telemetry as the monitor, without a
terminal. They do not read or write saved settings.

```sh
amdtop --print
amdtop --json | jq '.gpus[0].gtt.used_bytes'
amdtop --json --interval 1 --count 60 > run.ndjson
```

| Option | Effect |
|---|---|
| `--print` | one readable snapshot, with the 20 processes using the most RSS |
| `--json` | one JSON object per line, with every process |
| `--interval SECONDS` | time between `--json` samples, 0.5 to 3600 (default 1) |
| `--count N` | number of `--json` objects (default 1) |
| `--all` | include processes that do not use the GPU |
| `--no-processes` | leave out processes, including NPU clients |
| `--detail` | add `uid`, `threads` and `command` to processes |

Command lines can contain secrets. They are only included with `--detail`.

Rates need two samples, so the first snapshot appears after one interval.

| Exit code | Meaning |
|---|---|
| 0 | success, including when the reader closes early |
| 1 | output could not be written |
| 2 | invalid options |

Errors go to stderr.

## JSON

`schema_version` is 1. It increases when a field is removed or changes meaning,
not when one is added.

Units are in the field names: `_bytes`, `_bytes_per_second`, `_percent`,
`_celsius`, `_watts`, `_mhz` and `_rpm`. Byte counts are integers. `null` means
unknown or unsupported, never zero.

| Field | Contents |
|---|---|
| `timestamp` | UTC, RFC 3339 |
| `interval_seconds` | measured time since the previous sample |
| `cpu` | `load_average` covers 1, 5 and 15 minutes |
| `memory` | `available_bytes` is `MemAvailable`; `tmpfs` lists `/tmp` and `/dev/shm` if they are tmpfs |
| `swap` | `backing` is `zram`, `disk` or `zram+disk`; rates include zram |
| `system_fan_rpm` | system fan |
| `gpus` | in PCI address order |
| `npu` | `null` without an NPU |
| `processes` | absent with `--no-processes` |

See [Memory](MEMORY.md) for pressure, swap and process memory.

### `gpus`

`state` is `active`, `sleeping` or `unavailable`. Only active GPUs have
readings; amdtop does not wake a sleeping one. Without a GPU, `gpus` is `[]`.

### `npu`

`utilization_source` is `fdinfo` or `gpu_metrics`. `clients` is `null` when the
driver does not report them and absent with `--no-processes`.

### `processes`

There is one record per process. `gpus` has an entry for each GPU it uses,
identified by `pci`.

- `cpu_percent`: 100 is one logical CPU.
- `rss_change_60s_bytes`, `gtt_change_60s_bytes`: signed change over about 60
  seconds, `null` until there are enough samples.
