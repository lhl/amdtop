use std::cmp::Ordering;

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Row, Table};

use crate::app::{App, Section};
use crate::processes::{Column, Engines, GpuClient, Process};
use crate::theme::{SectionBox, Theme};

use super::section_block;

pub(super) fn draw(f: &mut Frame, area: Rect, app: &mut App) {
    let mut rows = process_rows(&app.processes);
    let total = rows.len();
    // Borders and the header take three rows.
    let page = usize::from(area.height.saturating_sub(3));
    let first = app.process_scroll.fit(total, page);
    let all = app.collapse.all_processes;

    let title = if app.is_collapsed(Section::Processes) {
        view_name(all).to_string()
    } else {
        process_title(view_name(all), first, page, total)
    };
    let block = section_block(app, Section::Processes, &title, SectionBox::Proc);
    let inner = block.inner(area);
    f.render_widget(block, area);

    if app.is_collapsed(Section::Processes) {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {} processes ", app.processes.len()),
                Style::default().fg(app.theme.graph_text()),
            ))),
            inner,
        );
        return;
    }

    let (sort, desc) = app.process_sort();
    sort_rows(&mut rows, sort, desc);
    let visible = &rows[first..(first + page).min(total)];
    draw_table(
        f,
        inner,
        &app.theme,
        visible,
        app.collapse.memory_columns,
        (sort, desc),
    );
}

fn view_name(all: bool) -> &'static str {
    if all { "ALL PROCESSES" } else { "PROCESSES" }
}

/// One line per GPU a process uses, or one line without a GPU.
struct ProcessRow<'a> {
    process: &'a Process,
    client: Option<&'a GpuClient>,
}

/// Native order: by GPU, then PID, with other processes last.
fn process_rows(processes: &[Process]) -> Vec<ProcessRow<'_>> {
    let mut rows: Vec<_> = processes
        .iter()
        .flat_map(|process| {
            let clients = process.gpus.iter().map(Some);
            let none = process.gpus.is_empty().then_some(None);
            clients
                .chain(none)
                .map(move |client| ProcessRow { process, client })
        })
        .collect();
    rows.sort_by_key(|row| row.client.map_or(usize::MAX, |client| client.gpu));
    rows
}

impl ProcessRow<'_> {
    fn engines(&self) -> Option<Engines> {
        self.client?.engines
    }

    /// Sort value of a numeric column.
    fn value(&self, column: Column) -> Option<f64> {
        let client = self.client;
        let engine = |pick: fn(Engines) -> i64| self.engines().map(|engines| pick(engines) as f64);
        match column {
            Column::Gpu => client.map(|client| client.gpu as f64),
            Column::Pid => Some(f64::from(self.process.pid)),
            Column::Name => None,
            Column::Rss => self.process.rss_kib.map(|kib| kib as f64),
            Column::Swap => self.process.swap_kib.map(|kib| kib as f64),
            Column::Vram => client.map(|client| client.vram_kib as f64),
            Column::Gtt => client.map(|client| client.gtt_kib as f64),
            Column::Gfx => engine(|engines| engines.gfx),
            Column::Compute => engine(|engines| engines.compute),
            Column::Dma => engine(|engines| engines.dma),
            Column::Cpu => self.process.cpu_percent,
            Column::RssChange => self.process.rss_change_kib.map(|kib| kib as f64),
            Column::GttChange => client
                .and_then(|client| client.gtt_change_kib)
                .map(|kib| kib as f64),
        }
    }

    fn cell(&self, column: Column) -> String {
        let client = self.client;
        match column {
            Column::Name => self.process.name.chars().take(24).collect(),
            Column::Rss => fmt_kib(self.process.rss_kib),
            Column::Swap => fmt_kib(self.process.swap_kib),
            Column::Vram => fmt_kib(client.map(|client| client.vram_kib)),
            Column::Gtt => fmt_kib(client.map(|client| client.gtt_kib)),
            Column::RssChange => fmt_change(self.process.rss_change_kib),
            Column::GttChange => fmt_change(client.and_then(|client| client.gtt_change_kib)),
            _ => self
                .value(column)
                .map_or_else(|| "—".into(), |value| format!("{value:.0}")),
        }
    }
}

/// Unknown values come last in either direction. Ties sort by PID so rows do
/// not jump around.
fn sort_rows(rows: &mut [ProcessRow<'_>], column: Column, desc: bool) {
    if column == Column::Gpu {
        if desc {
            rows.reverse();
        }
        return;
    }
    let directed = |order: Ordering| if desc { order.reverse() } else { order };
    rows.sort_by(|a, b| {
        let order = if column == Column::Name {
            directed(a.process.name.cmp(&b.process.name))
        } else {
            match (a.value(column), b.value(column)) {
                (Some(a), Some(b)) => directed(a.total_cmp(&b)),
                (a, b) => b.is_some().cmp(&a.is_some()),
            }
        };
        order.then(a.process.pid.cmp(&b.process.pid))
    });
}

fn draw_table(
    f: &mut Frame,
    area: Rect,
    theme: &Theme,
    rows: &[ProcessRow<'_>],
    memory: bool,
    (sort, desc): (Column, bool),
) {
    let columns = table_columns(area.width, memory, sort);
    let header = Row::new(
        columns
            .iter()
            .map(|&(column, _)| header_cell(column, memory, sort, desc)),
    )
    .style(
        Style::default()
            .fg(theme.proc_misc())
            .add_modifier(Modifier::BOLD),
    );
    let table_rows = rows.iter().map(|row| {
        let activity = row.engines().map_or(0, |engines| {
            engines.gfx.max(engines.compute).max(engines.dma)
        });
        Row::new(columns.iter().map(|&(column, _)| row.cell(column))).style(
            Style::default().fg(theme
                .process()
                .sample(activity.clamp(0, 100) as f64 / 100.0)),
        )
    });
    let widths = columns.iter().map(|&(_, width)| Constraint::Length(width));
    f.render_widget(Table::new(table_rows, widths).header(header), area);
}

const MIN_NAME_WIDTH: u16 = 15;

/// Preferred and minimum widths. The minimum fits any value in full.
fn column_widths(column: Column) -> (u16, u16) {
    match column {
        Column::Gpu => (4, 4),
        Column::Pid => (7, 7),
        Column::Name => (20, MIN_NAME_WIDTH),
        Column::Rss | Column::Swap | Column::Vram | Column::Gtt => (8, 7),
        Column::Gfx | Column::Dma | Column::Cpu => (6, 5),
        Column::Compute => (7, 6),
        Column::RssChange | Column::GttChange => (9, 8),
    }
}

/// The columns that fit and their widths. NAME takes the spare width; when it
/// gets too narrow, other columns are dropped.
fn table_columns(width: u16, memory: bool, sort: Column) -> Vec<(Column, u16)> {
    let drop_order: &[Column] = if memory {
        &[
            Column::Vram,
            Column::Swap,
            Column::GttChange,
            Column::Gtt,
            Column::RssChange,
            Column::Rss,
        ]
    } else {
        &[
            Column::Dma,
            Column::Cpu,
            Column::Rss,
            Column::Compute,
            Column::Gtt,
            Column::Gfx,
            Column::Vram,
        ]
    };
    let total =
        |columns: &[(Column, u16)]| columns.iter().map(|&(_, width)| width + 1).sum::<u16>() - 1;
    let sized = |pick: fn((u16, u16)) -> u16| -> Vec<_> {
        Column::view(memory)
            .iter()
            .map(|&column| (column, pick(column_widths(column))))
            .collect()
    };
    let mut columns = sized(|(preferred, _)| preferred);
    if total(&columns) > width {
        columns = sized(|(_, minimum)| minimum);
    }
    for &dropped in drop_order {
        if total(&columns) <= width {
            break;
        }
        columns.retain(|&(column, _)| column != dropped || column == sort);
    }
    let spare = i32::from(width) - i32::from(total(&columns));
    for (column, width) in &mut columns {
        if *column == Column::Name {
            *width = u16::try_from(i32::from(*width) + spare).unwrap_or(0);
        }
    }
    columns
}

/// The column label, with a direction arrow on the active sort column. Native
/// order is unmarked unless reversed.
fn header_cell(column: Column, memory: bool, sort: Column, desc: bool) -> String {
    let label = match column {
        Column::Gpu => "GPU",
        Column::Pid => "PID",
        Column::Name => "NAME",
        Column::Rss if memory => "RSS",
        Column::Rss => "MEM",
        Column::Vram => "VRAM",
        Column::Gtt => "GTT",
        Column::Gfx => "GFX%",
        Column::Compute => "COMP%",
        Column::Dma => "DMA%",
        Column::Cpu => "CPU%",
        Column::Swap => "SWAP",
        Column::RssChange => "ΔRSS60",
        Column::GttChange => "ΔGTT60",
    };
    if column == sort && (column != Column::Gpu || desc) {
        format!("{label}{}", if desc { "▼" } else { "▲" })
    } else {
        label.to_string()
    }
}

fn process_title(name: &str, first: usize, page: usize, total: usize) -> String {
    if total <= page {
        return name.to_string();
    }
    let last = (first + page).min(total);
    format!("{name} {}-{last}/{total}", first + 1)
}

const KIB_PER_MIB: u64 = 1 << 10;
const KIB_PER_GIB: u64 = 1 << 20;

fn fmt_kib(kib: Option<u64>) -> String {
    let Some(kib) = kib else {
        return "—".to_string();
    };
    if kib >= KIB_PER_GIB {
        format!("{:.1}G", kib as f64 / KIB_PER_GIB as f64)
    } else {
        format!("{}M", kib / KIB_PER_MIB)
    }
}

fn fmt_change(kib: Option<i64>) -> String {
    let Some(kib) = kib else {
        return "—".to_string();
    };
    let size = kib.unsigned_abs();
    let sign = match kib.signum() {
        1 => "+",
        -1 => "-",
        _ => return "0".to_string(),
    };
    if size < KIB_PER_MIB {
        format!("{sign}{size}K")
    } else {
        format!("{sign}{}", fmt_kib(Some(size)))
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::{draw_table, fmt_change, fmt_kib, process_rows, process_title, sort_rows};
    use crate::processes::{Column, Engines, GpuClient, Process};
    use crate::theme::{DEFAULT_THEME, Theme};

    const ENGINE_LABELS: [&str; 10] = [
        "GPU", "PID", "NAME", "MEM", "VRAM", "GTT", "GFX%", "COMP%", "DMA%", "CPU%",
    ];

    fn large_process() -> Process {
        Process {
            pid: 4_194_304,
            name: "fifteen-letters".into(),
            rss_kib: Some(1000 << 10),
            swap_kib: Some(1001 << 10),
            rss_change_kib: Some(-(1023 << 10)),
            cpu_percent: Some(3200.0),
            gpus: vec![GpuClient {
                gpu: 10,
                vram_kib: 117 << 20,
                gtt_kib: 1023 << 10,
                gtt_change_kib: Some(117 << 20),
                engines: Some(Engines {
                    gfx: 100,
                    compute: 100,
                    dma: 100,
                }),
                ..GpuClient::default()
            }],
            ..Process::default()
        }
    }

    /// The header and one row, split into cells.
    fn render(process: Process, width: u16, memory: bool, sort: Column) -> [Vec<String>; 2] {
        let backend = TestBackend::new(width - 2, 2);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let theme = Theme::load(DEFAULT_THEME);
        let processes = [process];
        terminal
            .draw(|f| {
                let rows = process_rows(&processes);
                draw_table(f, f.area(), &theme, &rows, memory, (sort, true));
            })
            .expect("draw process table");
        let buffer = terminal.backend().buffer();
        [0, 1].map(|y| {
            let line: String = (0..buffer.area.width)
                .map(|x| buffer[(x, y)].symbol())
                .collect();
            line.split_whitespace().map(str::to_string).collect()
        })
    }

    #[test]
    fn every_engine_column_is_shown_in_full_at_80_columns() {
        for width in [80, 90, 91, 120] {
            let [header, values] = render(large_process(), width, false, Column::Gpu);
            assert_eq!(header[0], "GPU▼", "{width}");
            assert_eq!(header[1..], ENGINE_LABELS[1..], "{width}");
            assert_eq!(
                values,
                [
                    "10",
                    "4194304",
                    "fifteen-letters",
                    "1000M",
                    "117.0G",
                    "1023M",
                    "100",
                    "100",
                    "100",
                    "3200"
                ],
                "{width}"
            );
        }
    }

    #[test]
    fn every_memory_column_is_shown_in_full_at_80_columns() {
        for width in [80, 90, 91, 120] {
            let [header, values] = render(large_process(), width, true, Column::RssChange);
            assert_eq!(
                header,
                [
                    "GPU",
                    "PID",
                    "NAME",
                    "RSS",
                    "SWAP",
                    "VRAM",
                    "GTT",
                    "ΔRSS60▼",
                    "ΔGTT60"
                ],
                "{width}"
            );
            assert_eq!(
                values,
                [
                    "10",
                    "4194304",
                    "fifteen-letters",
                    "1000M",
                    "1001M",
                    "117.0G",
                    "1023M",
                    "-1023M",
                    "+117.0G"
                ],
                "{width}"
            );
        }
    }

    #[test]
    fn narrow_tables_drop_columns_instead_of_cutting_numbers() {
        let [header, values] = render(large_process(), 60, false, Column::Cpu);
        assert_eq!(
            header,
            ["GPU", "PID", "NAME", "VRAM", "GTT", "GFX%", "CPU%▼"]
        );
        assert_eq!(
            values,
            [
                "10",
                "4194304",
                "fifteen-letters",
                "117.0G",
                "1023M",
                "100",
                "3200"
            ]
        );

        let [header, values] = render(large_process(), 40, false, Column::Pid);
        assert_eq!(header, ["GPU", "PID▼", "NAME", "VRAM"]);
        assert_eq!(values[1], "4194304");

        let [header, _] = render(large_process(), 60, true, Column::Gtt);
        assert_eq!(header, ["GPU", "PID", "NAME", "RSS", "GTT▼", "ΔRSS60"]);
    }

    #[test]
    fn values_without_a_gpu_or_baseline_are_unknown() {
        let process = Process {
            pid: 1,
            name: "server".into(),
            ..Process::default()
        };
        let [_, engines] = render(process.clone(), 80, false, Column::Pid);
        assert_eq!(
            engines,
            ["—", "1", "server", "—", "—", "—", "—", "—", "—", "—"]
        );
        let [_, memory] = render(process, 80, true, Column::Pid);
        assert_eq!(memory, ["—", "1", "server", "—", "—", "—", "—", "—", "—"]);
    }

    fn process(pid: i32, name: &str, vram_kib: u64, rss_kib: Option<u64>) -> Process {
        Process {
            pid,
            name: name.into(),
            rss_kib,
            gpus: vec![GpuClient {
                vram_kib,
                ..GpuClient::default()
            }],
            ..Process::default()
        }
    }

    fn sorted(processes: &[Process], column: Column, desc: bool) -> Vec<i32> {
        let mut rows = process_rows(processes);
        sort_rows(&mut rows, column, desc);
        rows.iter().map(|row| row.process.pid).collect()
    }

    #[test]
    fn a_process_has_one_row_per_gpu_and_others_come_last() {
        let on = |gpus: &[usize]| {
            gpus.iter()
                .map(|&gpu| GpuClient {
                    gpu,
                    ..GpuClient::default()
                })
                .collect::<Vec<_>>()
        };
        let mut processes = [1, 2, 3].map(|pid| process(pid, "x", 0, None));
        processes[0].gpus = on(&[]);
        processes[1].gpus = on(&[0, 1]);
        processes[2].gpus = on(&[0]);
        let rows: Vec<_> = process_rows(&processes)
            .iter()
            .map(|row| (row.process.pid, row.client.map(|client| client.gpu)))
            .collect();
        assert_eq!(rows, [(2, Some(0)), (3, Some(0)), (2, Some(1)), (1, None)]);
    }

    #[test]
    fn usage_sorts_with_a_pid_tiebreak() {
        let processes = [
            process(100, "a", 1024, None),
            process(200, "b", 512, None),
            process(300, "c", 512, None),
        ];
        assert_eq!(sorted(&processes, Column::Vram, true), [100, 200, 300]);
        assert_eq!(sorted(&processes, Column::Vram, false), [200, 300, 100]);
    }

    #[test]
    fn names_sort_in_both_directions() {
        let processes = [
            process(5, "bravo", 0, None),
            process(20, "alpha", 0, None),
            process(30, "charlie", 0, None),
        ];
        assert_eq!(sorted(&processes, Column::Name, false), [20, 5, 30]);
        assert_eq!(sorted(&processes, Column::Name, true), [30, 5, 20]);
    }

    #[test]
    fn native_order_can_be_reversed() {
        let processes = [3, 1, 2].map(|pid| process(pid, "x", 0, None));
        assert_eq!(sorted(&processes, Column::Gpu, false), [3, 1, 2]);
        assert_eq!(sorted(&processes, Column::Gpu, true), [2, 1, 3]);
    }

    #[test]
    fn unknown_values_sort_last_in_both_directions() {
        let processes = [
            process(1, "a", 0, None),
            process(2, "b", 0, Some(512)),
            process(3, "c", 0, Some(0)),
        ];
        assert_eq!(sorted(&processes, Column::Rss, true), [2, 3, 1]);
        assert_eq!(sorted(&processes, Column::Rss, false), [3, 2, 1]);
    }

    #[test]
    fn title_shows_the_visible_range_only_when_rows_are_hidden() {
        assert_eq!(process_title("PROCESSES", 0, 10, 10), "PROCESSES");
        assert_eq!(process_title("PROCESSES", 0, 10, 30), "PROCESSES 1-10/30");
        assert_eq!(process_title("PROCESSES", 25, 10, 30), "PROCESSES 26-30/30");
    }

    #[test]
    fn memory_uses_compact_binary_units() {
        assert_eq!(fmt_kib(Some(512 << 10)), "512M");
        assert_eq!(fmt_kib(Some(3 << 20)), "3.0G");
        assert_eq!(fmt_kib(None), "—");
        assert_eq!(fmt_change(Some(0)), "0");
        assert_eq!(fmt_change(Some(-300)), "-300K");
        assert_eq!(fmt_change(Some(3 << 20)), "+3.0G");
        assert_eq!(fmt_change(None), "—");
    }
}
