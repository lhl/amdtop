use std::cmp::Ordering;

use ratatui::Frame;
use ratatui::layout::{Constraint, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Row, Table};

use crate::app::{App, PROCESS_COLUMNS, Section};
use crate::theme::{SectionBox, Theme};

use super::section_block;

pub(super) fn draw(f: &mut Frame, area: Rect, app: &mut App) {
    let total: usize = app
        .active_apps()
        .map(|a| a.stat.fdinfo.proc_usage.len())
        .sum();
    // Borders and the header take three rows.
    let page = usize::from(area.height.saturating_sub(3));
    let first = app.process_scroll.fit(total, page);
    let app = &*app;

    let title = if app.is_collapsed(Section::Processes) {
        "PROCESSES".to_string()
    } else {
        process_title(first, page, total)
    };
    let block = section_block(app, Section::Processes, &title, SectionBox::Proc);
    let inner = block.inner(area);
    f.render_widget(block, area);

    if app.is_collapsed(Section::Processes) {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                format!(" {total} processes "),
                Style::default().fg(app.theme.graph_text()),
            ))),
            inner,
        );
        return;
    }

    let mut rows = collect_process_rows(app);
    sort_process_rows(&mut rows, app.process_sort_key, app.process_sort_desc);

    let visible = &rows[first..(first + page).min(rows.len())];
    draw_table(
        f,
        inner,
        &app.theme,
        visible,
        app.process_sort_key,
        app.process_sort_desc,
    );
}

fn draw_table(
    f: &mut Frame,
    area: Rect,
    theme: &Theme,
    rows: &[ProcessRow],
    sort_key: usize,
    desc: bool,
) {
    let columns = table_columns(area.width, sort_key);
    let pick = |cells: Vec<String>| {
        Row::new(
            columns
                .iter()
                .map(|&(column, _)| cells[column].clone())
                .collect::<Vec<_>>(),
        )
    };
    let header = pick(header_cells(sort_key, desc)).style(
        Style::default()
            .fg(theme.proc_misc())
            .add_modifier(Modifier::BOLD),
    );
    let table_rows = rows.iter().map(|row| {
        let gpu_activity = row.gfx.max(row.compute).max(row.dma).clamp(0, 100) as f64;
        pick(vec![
            row.gpu.to_string(),
            row.pid.to_string(),
            row.name.chars().take(24).collect::<String>(),
            fmt_kib(row.rss_kb),
            fmt_kib(Some(row.vram_kib)),
            fmt_kib(Some(row.gtt_kib)),
            row.gfx.to_string(),
            row.compute.to_string(),
            row.dma.to_string(),
            row.cpu.to_string(),
        ])
        .style(Style::default().fg(theme.process().sample(gpu_activity / 100.0)))
    });
    let widths = columns.iter().map(|&(_, width)| Constraint::Length(width));
    f.render_widget(Table::new(table_rows, widths).header(header), area);
}

/// The columns that fit, as `PROCESS_COLUMNS` indices and widths. NAME takes
/// the spare width; when it gets too narrow, other columns are dropped.
fn table_columns(width: u16, sort_key: usize) -> Vec<(usize, u16)> {
    const NAME: usize = 2;
    const MIN_NAME: u16 = 15;
    const WIDE: [u16; 10] = [4, 7, 20, 8, 8, 8, 6, 7, 6, 6];
    const COMPACT: [u16; 10] = [4, 7, MIN_NAME, 7, 7, 7, 5, 6, 5, 5];
    // DMA%, CPU%, MEM, COMP%, GTT, GFX%, VRAM.
    const DROP_ORDER: [usize; 7] = [8, 9, 3, 7, 5, 6, 4];

    let total =
        |columns: &[(usize, u16)]| columns.iter().map(|&(_, width)| width + 1).sum::<u16>() - 1;
    let mut columns: Vec<_> = WIDE.into_iter().enumerate().collect();
    if total(&columns) > width {
        columns = COMPACT.into_iter().enumerate().collect();
    }
    for dropped in DROP_ORDER {
        if total(&columns) <= width {
            break;
        }
        columns.retain(|&(column, _)| column != dropped || column == sort_key);
    }
    let others = total(&columns) - columns[NAME].1;
    columns[NAME].1 = width.saturating_sub(others);
    columns
}

/// One flattened process-table row. Collecting into plain structs lets the
/// table sort across GPUs without touching the live backend state.
struct ProcessRow {
    gpu: usize,
    pid: i32,
    name: String,
    rss_kb: Option<u64>,
    vram_kib: u64,
    gtt_kib: u64,
    gfx: i64,
    compute: i64,
    dma: i64,
    cpu: i64,
}

fn collect_process_rows(app: &App) -> Vec<ProcessRow> {
    app.gpus
        .iter()
        .enumerate()
        .filter_map(|(gi, gpu)| gpu.app.as_ref().map(|gpu_app| (gi, gpu_app)))
        .flat_map(|(gi, a)| {
            a.stat.fdinfo.proc_usage.iter().map(move |pu| ProcessRow {
                gpu: gi,
                pid: pu.pid,
                name: pu.name.clone(),
                rss_kb: app.process_rss_kb(pu.pid),
                vram_kib: pu.usage.vram_usage,
                gtt_kib: pu.usage.gtt_usage,
                gfx: pu.usage.gfx,
                compute: pu.usage.compute,
                dma: pu.usage.dma,
                cpu: pu.usage.cpu,
            })
        })
        .collect()
}

/// Key 0 is the native order. Ties sort by PID so rows do not jump around.
fn sort_process_rows(rows: &mut [ProcessRow], key: usize, desc: bool) {
    if key == 0 {
        if desc {
            rows.reverse();
        }
        return;
    }
    rows.sort_by(|a, b| {
        let order = match key {
            1 => a.pid.cmp(&b.pid),
            2 => a.name.cmp(&b.name),
            3 => a.rss_kb.unwrap_or(0).cmp(&b.rss_kb.unwrap_or(0)),
            4 => a.vram_kib.cmp(&b.vram_kib),
            5 => a.gtt_kib.cmp(&b.gtt_kib),
            6 => a.gfx.cmp(&b.gfx),
            7 => a.compute.cmp(&b.compute),
            8 => a.dma.cmp(&b.dma),
            9 => a.cpu.cmp(&b.cpu),
            _ => return Ordering::Equal,
        };
        let order = if desc { order.reverse() } else { order };
        order.then(a.pid.cmp(&b.pid))
    });
}

/// The header labels, with a direction arrow appended to the active sort
/// column. Native order is unmarked unless reversed.
fn header_cells(sort_key: usize, desc: bool) -> Vec<String> {
    PROCESS_COLUMNS
        .iter()
        .enumerate()
        .map(|(col, label)| {
            if col == sort_key && (sort_key > 0 || desc) {
                format!("{label}{}", if desc { "▼" } else { "▲" })
            } else {
                (*label).to_string()
            }
        })
        .collect()
}

fn process_title(first: usize, page: usize, total: usize) -> String {
    if total <= page {
        return "PROCESSES".to_string();
    }
    let last = (first + page).min(total);
    format!("PROCESSES {}-{last}/{total}", first + 1)
}

fn fmt_kib(kib: Option<u64>) -> String {
    const KIB_PER_MIB: u64 = 1 << 10;
    const KIB_PER_GIB: u64 = 1 << 20;

    let Some(kib) = kib else {
        return "-".to_string();
    };
    if kib >= KIB_PER_GIB {
        format!("{:.1}G", kib as f64 / KIB_PER_GIB as f64)
    } else {
        format!("{}M", kib / KIB_PER_MIB)
    }
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::{ProcessRow, draw_table, fmt_kib, header_cells, process_title, sort_process_rows};
    use crate::theme::{DEFAULT_THEME, Theme};

    /// The header and one row of large values, split into cells.
    fn render_large_values(terminal_width: u16, sort_key: usize) -> [Vec<String>; 2] {
        let row = ProcessRow {
            gpu: 10,
            pid: 4_194_304,
            name: "fifteen-letters".into(),
            rss_kb: Some(1000 << 10),
            vram_kib: 117 << 20,
            gtt_kib: 1023 << 10,
            gfx: 100,
            compute: 100,
            dma: 100,
            cpu: 3200,
        };
        let backend = TestBackend::new(terminal_width - 2, 2);
        let mut terminal = Terminal::new(backend).expect("test terminal");
        let theme = Theme::load(DEFAULT_THEME);
        terminal
            .draw(|f| draw_table(f, f.area(), &theme, &[row], sort_key, true))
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
    fn every_column_is_shown_in_full_at_80_columns() {
        for width in [80, 90, 91, 120] {
            let [header, values] = render_large_values(width, 7);
            assert_eq!(header, header_cells(7, true), "{width}");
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
    fn narrow_tables_drop_columns_instead_of_cutting_numbers() {
        let [header, values] = render_large_values(60, 9);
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

        let [header, values] = render_large_values(40, 1);
        assert_eq!(header, ["GPU", "PID▼", "NAME", "VRAM"]);
        assert_eq!(values[1], "4194304");
    }

    fn test_row(pid: i32, vram_kib: u64, name: &str, rss_kb: Option<u64>) -> ProcessRow {
        ProcessRow {
            gpu: 0,
            pid,
            name: name.to_string(),
            rss_kb,
            vram_kib,
            gtt_kib: 0,
            gfx: 0,
            compute: 0,
            dma: 0,
            cpu: 0,
        }
    }

    fn pids(rows: &[ProcessRow]) -> Vec<i32> {
        rows.iter().map(|row| row.pid).collect()
    }

    #[test]
    fn title_shows_the_visible_range_only_when_rows_are_hidden() {
        assert_eq!(process_title(0, 10, 10), "PROCESSES");
        assert_eq!(process_title(0, 10, 30), "PROCESSES 1-10/30");
        assert_eq!(process_title(25, 10, 30), "PROCESSES 26-30/30");
    }

    #[test]
    fn memory_columns_use_compact_binary_units() {
        assert_eq!(fmt_kib(Some(512 << 10)), "512M");
        assert_eq!(fmt_kib(Some(3 << 20)), "3.0G");
        assert_eq!(fmt_kib(None), "-");
    }

    #[test]
    fn vram_descending_orders_highest_first_with_pid_tiebreak() {
        let mut rows = vec![
            test_row(300, 512, "c", None),
            test_row(100, 1024, "a", None),
            test_row(200, 512, "b", None),
        ];

        sort_process_rows(&mut rows, 4, true);

        assert_eq!(pids(&rows), vec![100, 200, 300]);
    }

    #[test]
    fn name_sorts_lexicographically_in_both_directions() {
        let mut rows = vec![
            test_row(5, 0, "bravo", None),
            test_row(20, 0, "alpha", None),
            test_row(30, 0, "charlie", None),
        ];

        sort_process_rows(&mut rows, 2, false);
        assert_eq!(pids(&rows), vec![20, 5, 30]);

        sort_process_rows(&mut rows, 2, true);
        assert_eq!(pids(&rows), vec![30, 5, 20]);
    }

    #[test]
    fn native_key_keeps_or_reverses_existing_order() {
        let mut rows = vec![
            test_row(3, 300, "c", None),
            test_row(1, 100, "a", None),
            test_row(2, 200, "b", None),
        ];

        sort_process_rows(&mut rows, 0, false);
        assert_eq!(pids(&rows), vec![3, 1, 2]);

        sort_process_rows(&mut rows, 0, true);
        assert_eq!(pids(&rows), vec![2, 1, 3]);
        assert_eq!(header_cells(0, true)[0], "GPU▼");
    }

    #[test]
    fn missing_rss_sorts_as_zero() {
        let mut rows = vec![
            test_row(1, 0, "a", None),
            test_row(2, 0, "b", Some(512)),
            test_row(3, 0, "c", Some(0)),
        ];

        sort_process_rows(&mut rows, 3, true);
        assert_eq!(pids(&rows), vec![2, 1, 3]);

        sort_process_rows(&mut rows, 3, false);
        assert_eq!(pids(&rows), vec![1, 3, 2]);
    }

    #[test]
    fn header_marks_only_the_active_sort_column() {
        let cells = header_cells(4, true);
        assert_eq!(cells[4], "VRAM▼");
        assert_eq!(cells[0], "GPU");
        assert_eq!(cells[1], "PID");

        let native = header_cells(0, false);
        assert_eq!(
            native,
            vec![
                "GPU", "PID", "NAME", "MEM", "VRAM", "GTT", "GFX%", "COMP%", "DMA%", "CPU%"
            ]
        );
    }
}
