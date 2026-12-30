//! Modern TUI rendering: rounded borders, theme-defined gradients, braille
//! history graphs, collapsible CPU/GPU/NPU/Processes sections.
//!
//! GPU layout (nvitop/nvtop-inspired): one horizontal band per GPU.
//!   left column  -> identity + stats (index, name, bus-id, temp/pwr/clk/fan)
//!   right column -> GFX gauge, MEM/GTT gauge, braille history
//! Multi-GPU friendly: bands stack vertically.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::symbols::border;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};

use crate::app::{App, Section};
use crate::clock::Utc;
use crate::gauge;
use crate::theme::{SectionBox, Theme};

mod cpu;
mod gpu;
mod help;
mod npu;
mod processes;

#[cfg(test)]
mod spans {
    use ratatui::style::Color;
    use ratatui::text::Span;

    pub fn text(spans: &[Span]) -> String {
        spans.iter().map(|span| span.content.as_ref()).collect()
    }

    pub fn color(spans: &[Span], content: &str) -> Color {
        spans
            .iter()
            .find(|span| span.content == content)
            .and_then(|span| span.style.fg)
            .unwrap_or_else(|| panic!("no span {content:?} in {:?}", text(spans)))
    }
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let area = f.area();
    if let Some(bg) = page_background(app.theme.main_bg(), app.collapse.transparent) {
        f.render_widget(Block::default().style(Style::default().bg(bg)), area);
    }

    let sections = Sections {
        gpus: app.gpus.len() as u16,
        core_rows: cpu::grid_dimensions(app.cpu.cores.len().max(1)).1 as u16,
        npu_contexts: app.has_npu.then(|| npu::process_count(app) as u16),
        collapsed: Section::ALL.map(|section| app.is_collapsed(section)),
    };
    let heights = section_heights(area.height.saturating_sub(2), &sections);
    app.visible = heights.map(|height| height > 0);
    let [cpu, gpu, npu, processes] = heights;
    let rows = stack(area, [1, cpu, gpu, npu, processes]);

    draw_header(f, rows[0], app);
    cpu::draw(f, rows[1], app);
    gpu::draw(f, rows[2], app);
    if app.has_npu {
        npu::draw(f, rows[3], app);
    }
    processes::draw(f, rows[4], app);
    let footer = Rect {
        y: area.bottom().saturating_sub(1),
        height: area.height.min(1),
        ..area
    };
    draw_footer(f, footer, app);
    if app.show_help {
        help::draw(f, &app.theme);
    }
}

fn page_background(theme_bg: Option<Color>, transparent: bool) -> Option<Color> {
    theme_bg.filter(|_| !transparent)
}

struct Sections {
    gpus: u16,
    core_rows: u16,
    /// `None` without an NPU.
    npu_contexts: Option<u16>,
    collapsed: [bool; 4],
}

/// Heights of the CPU, GPU, NPU, and process sections, in that order.
///
/// Space goes to device identity and current readings first, then a few
/// process rows, then history graphs. Processes get whatever is left.
fn section_heights(available: u16, sections: &Sections) -> [u16; 4] {
    const CPU: usize = 0;
    const GPU: usize = 1;
    const NPU: usize = 2;
    const PROCESSES: usize = 3;

    let gpus = sections.gpus.max(1);
    let mut full = [
        7 + sections.core_rows,
        if sections.gpus == 0 { 3 } else { 2 + 6 * gpus },
        sections.npu_contexts.map_or(0, |n| 7 + n.min(6)),
        6,
    ];
    for (height, collapsed) in full.iter_mut().zip(sections.collapsed) {
        if collapsed {
            *height = (*height).min(3);
        }
    }

    let mut heights = [0; 4];
    heights[GPU] = (2 + 2 * gpus).min(full[GPU]).min(available);
    let mut left = available - heights[GPU];
    for (section, target) in [
        (CPU, 3),
        (NPU, 3),
        (CPU, 6),
        (PROCESSES, 4),
        (CPU, 7),
        (GPU, 2 + 4 * gpus),
        (NPU, 4),
        (PROCESSES, 6),
        (GPU, full[GPU]),
        (NPU, full[NPU]),
        (CPU, full[CPU]),
    ] {
        let extra = target.min(full[section]).saturating_sub(heights[section]);
        if extra <= left {
            heights[section] += extra;
            left -= extra;
        }
    }

    // Borders, the table header, and one process.
    if !sections.collapsed[PROCESSES] && heights[PROCESSES] + left >= 4 {
        heights[PROCESSES] += left;
    }
    heights
}

/// Rows from the top of `area`, clipped to its height.
fn stack(area: Rect, heights: impl IntoIterator<Item = u16>) -> Vec<Rect> {
    let mut y = area.y;
    heights
        .into_iter()
        .map(|height| {
            let height = height.min(area.bottom().saturating_sub(y));
            let row = Rect { y, height, ..area };
            y += height;
            row
        })
        .collect()
}

// ---------- shared ----------

fn section_block(app: &App, s: Section, title: &str, box_kind: SectionBox) -> Block<'static> {
    let focused = app.section == s;
    let indicator = collapse_indicator(app.is_collapsed(s));
    let title_span = Span::styled(
        format!(" {indicator} {title} "),
        Style::default()
            .fg(if focused {
                app.theme.hi_fg()
            } else {
                app.theme.title()
            })
            .add_modifier(Modifier::BOLD),
    );
    let border_color = if focused {
        app.theme.hi_fg()
    } else {
        app.theme.box_color(box_kind)
    };
    Block::default()
        .borders(Borders::ALL)
        .border_set(border::ROUNDED)
        .border_style(Style::default().fg(border_color))
        .title(title_span)
}

fn collapse_indicator(collapsed: bool) -> &'static str {
    if collapsed { "▸" } else { "▾" }
}

fn label(text: &str, theme: &Theme) -> Span<'static> {
    Span::styled(text.to_string(), Style::default().fg(theme.label()))
}

/// A reading in `color`, or a dim dash.
fn value(text: Option<String>, color: Color, theme: &Theme) -> Span<'static> {
    match text {
        Some(text) => Span::styled(text, Style::default().fg(color)),
        None => label("—", theme),
    }
}

/// Reaches the hottest color at 100°C.
fn temperature(celsius: Option<i64>, theme: &Theme) -> Span<'static> {
    let heat = celsius.unwrap_or(0) as f64 / 100.0;
    let text = celsius.map(|celsius| format!("{celsius}°C"));
    value(text, theme.temp().sample(heat), theme)
}

fn render_bar(app: &App, bar: gauge::Bar<'_>) -> Line<'static> {
    gauge::bar(bar, &app.theme, gauge::block_style(app.block_style))
}

// ---------- header ----------

fn draw_header(f: &mut Frame, area: Rect, app: &App) {
    let now = clock_string();
    let mut line = Line::from(vec![
        Span::styled(
            " amdtop ",
            Style::default()
                .fg(app.theme.hi_fg())
                .add_modifier(Modifier::BOLD),
        ),
        Span::styled(
            format!(
                " {} device{} ",
                app.gpus.len(),
                if app.gpus.len() == 1 { "" } else { "s" }
            ),
            Style::default().fg(app.theme.graph_text()),
        ),
        Span::styled(
            format!(" {now} "),
            Style::default().fg(app.theme.graph_text()),
        ),
    ]);
    if let Some(notice) = &app.notice {
        line.push_span(Span::styled(
            format!(" {notice} "),
            Style::default().fg(app.theme.hi_fg()),
        ));
    }
    f.render_widget(Paragraph::new(line), area);
}

fn clock_string() -> String {
    let Utc {
        month,
        day,
        hour,
        minute,
        second,
        ..
    } = Utc::now();
    format!("{month:02} {day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

// ---------- footer ----------

fn draw_footer(f: &mut Frame, area: Rect, app: &App) {
    let bg = app.theme.selected_bg();
    let key = Style::default()
        .fg(app.theme.hi_fg())
        .add_modifier(Modifier::BOLD)
        .bg(bg);
    let lbl = Style::default().fg(app.theme.main_fg()).bg(bg);
    let spans = vec![
        Span::styled(" q/ctrl-c ", key),
        Span::styled("quit  ", lbl),
        Span::styled("? ", key),
        Span::styled("help  ", lbl),
        Span::styled("tab ", key),
        Span::styled("section  ", lbl),
        Span::styled("space ", key),
        Span::styled("collapse  ", lbl),
        Span::styled("t/T ", key),
        Span::styled("theme ", lbl),
        Span::styled(
            format!("{} ", app.theme_name),
            Style::default()
                .fg(app.theme.selected_fg())
                .add_modifier(Modifier::BOLD)
                .bg(bg),
        ),
        Span::styled(" b ", key),
        Span::styled("blocks ", lbl),
        Span::styled(
            format!("{} ", app.block_style_name()),
            Style::default()
                .fg(app.theme.selected_fg())
                .add_modifier(Modifier::BOLD)
                .bg(bg),
        ),
    ];
    f.render_widget(
        Paragraph::new(Line::from(spans)).style(Style::default().bg(bg)),
        area,
    );
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::layout::Rect;
    use ratatui::style::Color;

    use crate::app::{App, NpuInfo, Section};

    use super::{Sections, collapse_indicator, draw, page_background, section_heights, stack};

    fn render(app: &mut App, width: u16, height: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
        terminal.draw(|f| draw(f, app)).expect("draw UI");
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol())
                    .collect::<String>()
                    + "\n"
            })
            .collect()
    }

    /// An NPU whose driver has fdinfo, but no GPU backend to read it.
    fn app_with_unmonitored_npu() -> App {
        let mut app = App::without_devices(None);
        app.has_npu = true;
        app.npu_info = Some(NpuInfo {
            name: "NPU Strix Halo".into(),
            bdf: "0000:c6:00.1".into(),
            fw_version: None,
            fdinfo_supported: true,
            engine_counter: true,
        });
        app
    }

    #[test]
    fn unmonitored_npu_does_not_claim_zero_contexts() {
        let mut app = app_with_unmonitored_npu();
        let screen = render(&mut app, 100, 40);
        assert!(screen.contains(" NPU contexts unavailable "), "{screen}");
        assert!(!screen.contains("no active NPU contexts"), "{screen}");
        assert!(!screen.contains("NPU NPU"), "{screen}");

        app.collapse.npu = true;
        let screen = render(&mut app, 100, 40);
        assert!(screen.contains("telemetry unavailable"), "{screen}");
        assert!(!screen.contains("0 contexts"), "{screen}");
    }

    #[test]
    fn missing_cpu_sensors_do_not_show_zero_ghz() {
        let screen = render(&mut App::without_devices(None), 100, 40);
        assert!(!screen.contains("GHz"), "{screen}");
        assert!(screen.contains(" —  —  —  load"), "{screen}");
    }

    /// Strix Halo: 32 threads, one GPU, one NPU.
    const STRIX_HALO: Sections = Sections {
        gpus: 1,
        core_rows: 8,
        npu_contexts: Some(0),
        collapsed: [false; 4],
    };

    // Terminal height minus the header and footer.
    #[test]
    fn full_layout_is_unchanged_on_tall_terminals() {
        assert_eq!(section_heights(48 - 2, &STRIX_HALO), [15, 8, 7, 16]);
    }

    #[test]
    fn medium_terminals_drop_the_core_grid_first() {
        assert_eq!(section_heights(36 - 2, &STRIX_HALO), [7, 8, 7, 12]);
    }

    #[test]
    fn small_terminals_keep_every_device_and_some_processes() {
        assert_eq!(section_heights(24 - 2, &STRIX_HALO), [7, 6, 4, 5]);
    }

    #[test]
    fn processes_come_before_graphs_below_24_rows() {
        assert_eq!(section_heights(23 - 2, &STRIX_HALO), [7, 6, 4, 4]);
        assert_eq!(section_heights(22 - 2, &STRIX_HALO), [7, 6, 3, 4]);
        assert_eq!(section_heights(20 - 2, &STRIX_HALO), [7, 4, 3, 4]);
    }

    #[test]
    fn hidden_sections_cannot_be_focused_or_collapsed() {
        let mut app = app_with_unmonitored_npu();
        app.section = Section::Processes;
        let screen = render(&mut app, 80, 12);
        assert!(!screen.contains("PROCESSES"), "{screen}");
        app.toggle_collapse();
        assert!(!app.collapse.processes);

        app.section = Section::Npu;
        app.next_section();
        assert!(app.section == Section::Cpu);
        app.prev_section();
        assert!(app.section == Section::Npu);

        render(&mut app, 80, 40);
        app.next_section();
        assert!(app.section == Section::Processes);
        app.toggle_collapse();
        assert!(app.collapse.processes);
    }

    #[test]
    fn tiny_terminals_drop_processes_before_devices() {
        assert_eq!(section_heights(12 - 2, &STRIX_HALO), [3, 4, 3, 0]);
        assert_eq!(section_heights(3, &STRIX_HALO), [0, 3, 0, 0]);
        assert_eq!(section_heights(0, &STRIX_HALO), [0; 4]);
    }

    #[test]
    fn every_gpu_keeps_identity_and_gauges_on_small_terminals() {
        let sections = Sections {
            gpus: 4,
            npu_contexts: None,
            ..STRIX_HALO
        };
        assert_eq!(section_heights(24 - 2, &sections), [7, 10, 0, 5]);
    }

    #[test]
    fn collapsed_sections_stay_three_rows() {
        let sections = Sections {
            collapsed: [true; 4],
            ..STRIX_HALO
        };
        assert_eq!(section_heights(46, &sections), [3; 4]);
    }

    #[test]
    fn stacked_rows_are_clipped_to_the_area() {
        let rows = stack(Rect::new(2, 1, 10, 4), [1, 2, 5, 1]);
        let spans: Vec<_> = rows.iter().map(|row| (row.y, row.height)).collect();
        assert_eq!(spans, [(1, 1), (2, 2), (4, 1), (5, 0)]);
    }

    #[test]
    fn transparency_overrides_the_theme_background() {
        let theme_bg = Some(Color::Rgb(1, 2, 3));
        assert_eq!(page_background(theme_bg, false), theme_bg);
        assert_eq!(page_background(theme_bg, true), None);
        assert_eq!(page_background(None, false), None);
    }

    #[test]
    fn collapse_indicator_matches_disclosure_conventions() {
        assert_eq!(collapse_indicator(true), "▸");
        assert_eq!(collapse_indicator(false), "▾");
    }
}
