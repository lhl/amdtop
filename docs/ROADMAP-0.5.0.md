# amdtop 0.5.0 roadmap

**Planned for 0.5.0:** find a process, follow it and see its details. The keys
below are proposals and build on the all-process view in
[0.4.0](ROADMAP-0.4.0.md).

## Process search, selection and inspection

| Proposed key | Action |
|---|---|
| `Up` / `Down`, `k` / `j` | Move the selected row instead of only scrolling. |
| `/` | Search names, PIDs and readable command lines. |
| `p` | Pause or resume sampling while keeping navigation available. |
| `f` | Follow the selected process as rankings change. |
| `i` | Toggle details: owner, command, service or container, memory and I/O. |
| `Esc` | Close the active overlay or clear the filter before quitting. |

- [ ] Add a selected row that scrolling and page keys keep in view.
- [ ] Preserve [existing shortcuts](../README.md#keybindings), including `d`
  for reverse sort. `/` currently opens help as an undocumented alias; keep `?`
  and `h`. Keep search input modal and update `?` help.
- [ ] Follow a process lifetime (PID and start time), not a row number. Release
  selection on exit rather than silently following a reused PID.
- [ ] Read proportional set size (PSS) from `smaps_rollup` once when details
  open, outside the UI thread. It can take hundreds of milliseconds for a large
  process. Include peak RSS and I/O counters when available.

**Check:** Exercise sorting while following, pause and resume without rate
spikes, unreadable details, a process exiting while its details are open and
resizing at 80×12, 80×24 and 120×48.

The design draws on
[kamjin3086/halotop at 28eb798](https://github.com/kamjin3086/halotop/tree/28eb798).
Credit the fork and preserve applicable notices when adapting code or tests.
