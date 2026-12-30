use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{
    App, GpuDevice, GpuMemory, MemPool, Section, dram_bandwidth, effective_power_cap,
    supported_metric,
};
use crate::gauge::{self, BlockStyle, Kind};
use crate::history::History;
use crate::theme::{SectionBox, Theme, UtilKind};

use crate::units::fmt_bytes;

use super::{label, render_bar, section_block, stack, temperature, value};

const GPU_VALUE_WIDTH: usize = 15;

pub(super) fn draw(f: &mut Frame, area: Rect, app: &App) {
    let block = section_block(app, Section::Gpu, "GPU", SectionBox::Gpu);
    let inner = block.inner(area);
    f.render_widget(block, area);

    if app.gpus.is_empty() {
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                " no AMD GPUs detected ",
                Style::default().fg(app.theme.graph_text()),
            ))),
            inner,
        );
        return;
    }

    if app.is_collapsed(Section::Gpu) {
        let mut spans: Vec<Span> = Vec::new();
        for (i, gpu) in app.gpus.iter().enumerate() {
            if gpu.is_sleeping() {
                spans.push(Span::styled(
                    format!(" GPU{i}  sleeping  "),
                    Style::default().fg(app.theme.inactive_fg()),
                ));
                continue;
            }
            let Some(a) = gpu.app.as_ref() else {
                spans.push(Span::styled(
                    format!(" GPU{i}  telemetry unavailable  "),
                    Style::default().fg(app.theme.inactive_fg()),
                ));
                continue;
            };

            let gfx = a.stat.activity.gfx;
            let memory = GpuMemory::from_app(a).fullest();
            spans.push(Span::styled(
                format!(
                    " GPU{}  GPU {}  {} {:>3}%  ",
                    i,
                    activity_text(gfx),
                    memory.label,
                    memory.percent.round() as i64
                ),
                Style::default().fg(gfx.map_or(app.theme.inactive_fg(), |gfx| {
                    app.theme.util_color(f64::from(gfx), UtilKind::Gpu)
                })),
            ));
        }
        f.render_widget(Paragraph::new(Line::from(spans)), inner);
        return;
    }

    // Each GPU gets an equal band of up to 6 rows.
    let band_height = (inner.height / app.gpus.len() as u16).clamp(1, 6);
    let bands = stack(inner, app.gpus.iter().map(|_| band_height));

    for (i, gpu) in app.gpus.iter().enumerate() {
        let band = bands[i];
        let sleeping = gpu.is_sleeping();
        if sleeping {
            draw_unavailable_gpu(f, band, app, i, gpu, true);
            continue;
        }
        let Some(a) = gpu.app.as_ref() else {
            draw_unavailable_gpu(f, band, app, i, gpu, false);
            continue;
        };

        // left: identity+stats (38), right: gauges+history
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Length(38), Constraint::Min(20)])
            .split(band);

        let left = stack(cols[0], [1; 5]);

        // line 0: GPU index + name
        let name = &gpu.device_path.device_name;
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!(" GPU{i} "),
                    Style::default()
                        .fg(app.theme.hi_fg())
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(short_name(name), Style::default().fg(app.theme.title())),
            ])),
            left[0],
        );
        // line 1: bus-id + type + maximum PCIe link
        let max_pcie_link = a
            .stat
            .sensors
            .as_ref()
            .and_then(|sensors| sensors.max_dpm_link)
            .map(|link| (link.r#gen, link.width));
        let kind = if a.device_info.is_apu { "APU" } else { "dGPU" };
        let mut device = format!(" {kind}");
        if let Some(link) = pcie_link_text(max_pcie_link) {
            device.push_str(&format!(" {link}"));
        }
        f.render_widget(
            Paragraph::new(Line::from(vec![
                label(" ", &app.theme),
                value(
                    Some(gpu.device_path.pci.to_string()),
                    app.theme.main_fg(),
                    &app.theme,
                ),
                label(&device, &app.theme),
            ])),
            left[1],
        );

        // line 2: power + edge temperature + memory temperature
        let sensors = a.stat.sensors.as_ref();
        let thermal = thermal_metrics(
            sensors
                .and_then(|sensors| sensors.any_hwmon_power())
                .map(|power| power.value),
            sensors
                .and_then(|sensors| sensors.power_cap.as_ref())
                .and_then(|cap| effective_power_cap(cap.current, cap.default)),
            sensors
                .and_then(|sensors| sensors.edge_temp.as_ref())
                .map(|temperature| temperature.current),
            sensors
                .and_then(|sensors| sensors.memory_temp.as_ref())
                .map(|temperature| temperature.current),
            &app.theme,
        );
        f.render_widget(Paragraph::new(Line::from(thermal)), left[2]);
        // line 3: clocks + fan
        let clocks = clocks_fan(
            sensors.and_then(|sensors| sensors.sclk),
            sensors.and_then(|sensors| sensors.mclk),
            sensors.and_then(|sensors| sensors.fan_rpm),
            a.device_info.is_apu,
            &app.theme,
        );
        f.render_widget(Paragraph::new(Line::from(clocks)), left[3]);
        // line 4: memory-controller utilization and/or SoC DRAM throughput
        let (reads, writes) = dram_bandwidth(a);
        let bandwidth = memory_bandwidth(a.stat.activity.umc, reads, writes, &app.theme);
        f.render_widget(Paragraph::new(Line::from(bandwidth)), left[4]);

        UsagePanel {
            gfx: a.stat.activity.gfx.map(f64::from),
            memory: GpuMemory::from_app(a),
            hist_gpu: &gpu.hist_gpu,
            hist_mem: &gpu.hist_mem,
        }
        .draw(f, cols[1], &app.theme, gauge::block_style(app.block_style));
    }
}

/// Right side of a GPU band: gauges above side-by-side history graphs.
struct UsagePanel<'a> {
    gfx: Option<f64>,
    memory: GpuMemory,
    hist_gpu: &'a History,
    hist_mem: &'a History,
}

impl UsagePanel<'_> {
    fn draw(&self, f: &mut Frame, area: Rect, theme: &Theme, style: &BlockStyle) {
        // Gauges come first; graphs and their labels use the remaining rows.
        let gtt_rows = u16::from(self.memory.gtt.is_some());
        let spare = area.height.saturating_sub(2 + gtt_rows);
        let graph_rows = spare.saturating_sub(1).min(3 - gtt_rows);
        let label_rows = u16::from(graph_rows > 0);
        let rows = stack(area, [1, 1, gtt_rows, graph_rows, label_rows]);
        let (gpu_bar, mem_bar, gtt_bar) = (rows[0], rows[1], rows[2]);
        let (graphs, labels) = (rows[3], rows[4]);

        let width = area.width as usize;
        let label_width = if self.memory.gtt.is_some() { 4 } else { 3 };
        let gpu_label = format!("{:<label_width$}", "GPU");
        f.render_widget(
            Paragraph::new(gauge::bar(
                gauge::Bar::new(&gpu_label, self.gfx, width, Kind::Gpu)
                    .with_value("", GPU_VALUE_WIDTH),
                theme,
                style,
            )),
            gpu_bar,
        );
        let memory_bar = |pool: MemPool| {
            let name = format!("{:<label_width$}", pool.label);
            let value = format!(
                "{} / {}",
                fmt_bytes(pool.used_bytes),
                fmt_bytes(pool.total_bytes)
            );
            Paragraph::new(gauge::bar(
                gauge::Bar::new(&name, Some(pool.percent), width, Kind::Mem)
                    .with_value(&value, GPU_VALUE_WIDTH),
                theme,
                style,
            ))
        };
        f.render_widget(memory_bar(self.memory.primary), mem_bar);
        if let Some(gtt) = self.memory.gtt {
            f.render_widget(memory_bar(gtt), gtt_bar);
        }

        let halves = Layout::horizontal([Constraint::Ratio(1, 2), Constraint::Ratio(1, 2)]);
        let [gpu_graph, mem_graph] = halves.clone().spacing(2).areas(graphs);
        render_graph(
            f,
            gpu_graph,
            self.hist_gpu
                .braille_graph(gpu_graph.width as usize, graph_rows as usize, theme.gpu()),
        );
        render_graph(
            f,
            mem_graph,
            self.hist_mem.braille_graph(
                mem_graph.width as usize,
                graph_rows as usize,
                theme.used(),
            ),
        );

        let [gpu_label, mem_label] = halves.spacing(2).areas(labels);
        f.render_widget(
            Paragraph::new(Line::from(label("GPU util", theme))),
            gpu_label,
        );
        f.render_widget(
            Paragraph::new(Line::from(label(&memory_graph_label(&self.memory), theme))),
            mem_label,
        );
    }
}

fn activity_text(percent: Option<u16>) -> String {
    percent.map_or_else(|| " N/A".to_string(), |percent| format!("{percent:>3}%"))
}

fn memory_graph_label(memory: &GpuMemory) -> String {
    if memory.gtt.is_some() {
        format!("MEM fullest: {}", memory.fullest().label)
    } else {
        "MEM".to_string()
    }
}

fn draw_unavailable_gpu(
    f: &mut Frame,
    band: Rect,
    app: &App,
    index: usize,
    gpu: &GpuDevice,
    sleeping: bool,
) {
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Length(38), Constraint::Min(20)])
        .split(band);
    let left = stack(cols[0], [1; 5]);

    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled(
                format!(" GPU{index} "),
                Style::default()
                    .fg(app.theme.hi_fg())
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                short_name(&gpu.device_path.device_name),
                Style::default().fg(app.theme.title()),
            ),
        ])),
        left[0],
    );
    f.render_widget(
        Paragraph::new(Line::from(label(
            &format!(" {}", gpu.device_path.pci),
            &app.theme,
        ))),
        left[1],
    );
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            format!(" {}", unavailable_status(sleeping)),
            Style::default().fg(app.theme.inactive_fg()),
        ))),
        left[2],
    );

    let right = stack(cols[1], [1, 1, 3, 1]);
    let width = cols[1].width as usize;
    f.render_widget(
        Paragraph::new(render_bar(
            app,
            gauge::Bar::new("GPU", None, width, Kind::Gpu).with_value("", GPU_VALUE_WIDTH),
        )),
        right[0],
    );
    f.render_widget(
        Paragraph::new(render_bar(
            app,
            gauge::Bar::new("MEM", None, width, Kind::Mem).with_value("— / —", GPU_VALUE_WIDTH),
        )),
        right[1],
    );
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            unavailable_detail(sleeping),
            Style::default().fg(app.theme.inactive_fg()),
        ))),
        right[2],
    );
}

fn unavailable_status(is_sleeping: bool) -> &'static str {
    if is_sleeping {
        "sleeping"
    } else {
        "telemetry unavailable"
    }
}

fn unavailable_detail(is_sleeping: bool) -> &'static str {
    if is_sleeping {
        "telemetry resumes when the device wakes"
    } else {
        "telemetry initialization failed; retrying"
    }
}

fn thermal_metrics(
    power_watts: Option<u32>,
    cap_watts: Option<u32>,
    gpu_celsius: Option<i64>,
    memory_celsius: Option<i64>,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if let Some(power) = power_watts {
        let text = cap_watts.map_or_else(|| format!("{power}W"), |cap| format!("{power}/{cap}W"));
        spans.push(label(" ", theme));
        spans.push(value(Some(text), theme.power(), theme));
    }
    for (name, celsius) in [("GPU ", gpu_celsius), ("MEM ", memory_celsius)] {
        if celsius.is_some() {
            let gap = if spans.is_empty() { " " } else { "  " };
            spans.push(label(&format!("{gap}{name}"), theme));
            spans.push(temperature(celsius, theme));
        }
    }
    spans
}

/// APUs have no fan of their own; the CPU section shows the system fan.
fn clocks_fan(
    sclk: Option<u32>,
    mclk: Option<u32>,
    fan_rpm: Option<u32>,
    is_apu: bool,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let clock = |mhz: Option<u32>| mhz.map(|mhz| format!("{mhz}M"));
    let mut spans = vec![
        label(" sclk ", theme),
        value(clock(sclk), theme.clock(), theme),
        label("  mclk ", theme),
        value(clock(mclk), theme.main_fg(), theme),
    ];
    if fan_rpm.is_some() || !is_apu {
        spans.push(label("  fan ", theme));
        spans.push(value(
            fan_rpm.map(|rpm| format!("{rpm}r")),
            theme.fan(),
            theme,
        ));
    }
    spans
}

fn memory_bandwidth(
    umc_percent: Option<u16>,
    dram_reads_mb_s: Option<u16>,
    dram_writes_mb_s: Option<u16>,
    theme: &Theme,
) -> Vec<Span<'static>> {
    let mut spans = Vec::new();
    if let Some(percent) = supported_metric(umc_percent) {
        spans.push(label(" MBW ", theme));
        spans.push(value(Some(format!("{percent}%")), theme.bandwidth(), theme));
    }
    let reads = supported_metric(dram_reads_mb_s);
    let writes = supported_metric(dram_writes_mb_s);
    if reads.is_some() || writes.is_some() {
        let gap = if spans.is_empty() { " " } else { "  " };
        spans.push(label(&format!("{gap}DRAM R "), theme));
        spans.push(value(
            reads.map(fmt_bandwidth_rate),
            theme.bandwidth(),
            theme,
        ));
        spans.push(label(" W ", theme));
        spans.push(value(
            writes.map(fmt_bandwidth_rate),
            theme.bandwidth(),
            theme,
        ));
    }
    spans
}

fn fmt_bandwidth_rate(mb_per_second: u16) -> String {
    if mb_per_second >= 1_000 {
        format!("{:.1}G/s", f64::from(mb_per_second) / 1_000.0)
    } else {
        format!("{mb_per_second}M/s")
    }
}

fn pcie_link_text(link: Option<(u8, u8)>) -> Option<String> {
    link.map(|(generation, width)| format!("PCIe{generation}.0×{width}"))
}

fn render_graph(f: &mut Frame, area: Rect, lines: Vec<Line<'static>>) {
    for (line, row) in lines.into_iter().zip(area.rows()) {
        f.render_widget(Paragraph::new(line), row);
    }
}

fn short_name(s: &str) -> String {
    s.replace("AMD Radeon Graphics", "Radeon")
        .replace("AMD Radeon", "Radeon")
        .chars()
        .take(26)
        .collect()
}

#[cfg(test)]
mod tests {
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use crate::app::GpuMemory;
    use crate::gauge;
    use crate::history::History;
    use crate::theme::{DEFAULT_THEME, Theme};

    use super::{
        UsagePanel, clocks_fan, effective_power_cap, fmt_bandwidth_rate, fmt_bytes,
        memory_bandwidth, pcie_link_text, short_name, thermal_metrics, unavailable_detail,
        unavailable_status,
    };
    use crate::ui::spans::{color, text};

    #[test]
    fn only_discrete_gpus_show_a_missing_fan() {
        let theme = Theme::load(DEFAULT_THEME);
        let clocks = |fan, is_apu| text(&clocks_fan(Some(2482), Some(1000), fan, is_apu, &theme));
        // The left column is 38 wide.
        assert_eq!(
            clocks(Some(1200), false),
            " sclk 2482M  mclk 1000M  fan 1200r"
        );
        assert_eq!(clocks(None, false), " sclk 2482M  mclk 1000M  fan —");
        assert_eq!(clocks(None, true), " sclk 2482M  mclk 1000M");
        assert_eq!(
            text(&clocks_fan(None, None, None, true, &theme)),
            " sclk —  mclk —"
        );
    }

    #[test]
    fn maximum_pcie_link_uses_compact_identity_text() {
        assert_eq!(pcie_link_text(Some((4, 16))), Some("PCIe4.0×16".into()));
        assert_eq!(pcie_link_text(None), None);
    }

    const GIB: u64 = 1 << 30;

    fn render_usage(memory: GpuMemory) -> Vec<String> {
        render_usage_rows(memory, 6)
    }

    fn render_usage_rows(memory: GpuMemory, height: u16) -> Vec<String> {
        let mut history = History::new(80);
        history.push(100);
        let theme = Theme::load(DEFAULT_THEME);
        let mut terminal = Terminal::new(TestBackend::new(80, height)).expect("test terminal");
        terminal
            .draw(|f| {
                UsagePanel {
                    gfx: Some(35.0),
                    memory,
                    hist_gpu: &history,
                    hist_mem: &history,
                }
                .draw(f, f.area(), &theme, gauge::block_style(0));
            })
            .expect("draw usage panel");
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| (0..80).map(|x| buffer[(x, y)].symbol()).collect())
            .collect()
    }

    fn track_start(row: &str) -> Option<usize> {
        row.chars().position(|c| c == '▊' || c == '░')
    }

    #[test]
    fn large_apu_carve_out_renders_both_pools_in_the_same_height() {
        let rows = render_usage(GpuMemory::new(
            true,
            (58 * GIB, 64 * GIB),
            (109 << 20, 32 * GIB),
        ));

        assert!(rows[0].starts_with("GPU  ") && rows[0].contains(" 35%"));
        assert!(rows[1].starts_with("VRAM ") && rows[1].contains(" 91%    58.0G / 64.0G"));
        assert!(rows[2].starts_with("GTT  ") && rows[2].contains("  0%     109M / 32.0G"));
        assert_eq!(track_start(&rows[0]), Some(5));
        assert_eq!(track_start(&rows[1]), Some(5));
        assert_eq!(track_start(&rows[2]), Some(5));
        assert!(rows[5].contains("GPU util") && rows[5].contains("MEM fullest: VRAM"));
    }

    #[test]
    fn short_bands_keep_gauges_and_drop_graphs() {
        let small = GpuMemory::new(true, (0, GIB / 2), (32 * GIB, 117 * GIB));
        let rows = render_usage_rows(small, 2);
        assert!(rows[0].starts_with("GPU ▊") && rows[1].starts_with("MEM ▊"));
        let rows = render_usage_rows(small, 4);
        assert!(rows[1].starts_with("MEM ▊") && rows[3].starts_with("GPU util"));

        let large = GpuMemory::new(true, (58 * GIB, 64 * GIB), (109 << 20, 32 * GIB));
        let rows = render_usage_rows(large, 4);
        assert!(rows[1].starts_with("VRAM") && rows[2].starts_with("GTT"));
    }

    #[test]
    fn small_apu_carve_out_keeps_the_single_memory_gauge() {
        let rows = render_usage(GpuMemory::new(true, (0, GIB / 2), (32 * GIB, 117 * GIB)));

        assert!(rows[0].starts_with("GPU ▊"));
        assert!(rows[1].starts_with("MEM ▊") && rows[1].contains("32.0G / 117.5G"));
        assert!(!rows.concat().contains("GTT"));
        assert!(rows[5].trim_end().ends_with("MEM"));
    }

    #[test]
    fn missing_activity_is_not_shown_as_idle() {
        assert_eq!(super::activity_text(Some(0)), "  0%");
        assert_eq!(super::activity_text(None), " N/A");
    }

    #[test]
    fn byte_formatting_uses_binary_units() {
        assert_eq!(fmt_bytes(512 << 20), "512M");
        assert_eq!(fmt_bytes(3 << 30), "3.0G");
    }

    #[test]
    fn bandwidth_shows_only_supported_metrics() {
        let theme = Theme::load(DEFAULT_THEME);
        let bandwidth = |umc, reads, writes| text(&memory_bandwidth(umc, reads, writes, &theme));
        let both = bandwidth(Some(42), Some(65_000), Some(65_000));
        assert_eq!(both, " MBW 42%  DRAM R 65.0G/s W 65.0G/s");
        assert!(both.len() <= 38);
        assert_eq!(bandwidth(Some(42), None, None), " MBW 42%");
        assert_eq!(
            bandwidth(None, Some(10_860), Some(5_257)),
            " DRAM R 10.9G/s W 5.3G/s"
        );
        assert_eq!(bandwidth(None, None, None), "");
        assert_eq!(bandwidth(None, Some(u16::MAX), Some(u16::MAX)), "");
        assert_eq!(
            bandwidth(None, Some(u16::MAX), Some(512)),
            " DRAM R — W 512M/s"
        );
        assert_eq!(fmt_bandwidth_rate(999), "999M/s");
        assert_eq!(fmt_bandwidth_rate(1_000), "1.0G/s");
    }

    #[test]
    fn thermal_metrics_are_power_first_and_omit_missing_values() {
        let theme = Theme::load(DEFAULT_THEME);
        let thermal =
            |power, cap, gpu, memory| text(&thermal_metrics(power, cap, gpu, memory, &theme));
        assert_eq!(
            thermal(Some(57), Some(303), Some(45), Some(70)),
            " 57/303W  GPU 45°C  MEM 70°C"
        );
        assert_eq!(thermal(Some(9), None, None, None), " 9W");
        assert_eq!(thermal(None, None, None, Some(70)), " MEM 70°C");
        assert_eq!(thermal(None, None, None, None), "");
    }

    #[test]
    fn labels_are_dim_and_temperatures_show_heat() {
        let theme = Theme::load(DEFAULT_THEME);
        let thermal = thermal_metrics(Some(57), None, Some(45), Some(100), &theme);
        assert_eq!(color(&thermal, "  GPU "), theme.label());
        assert_eq!(color(&thermal, "45°C"), theme.temp().sample(0.45));
        assert_eq!(color(&thermal, "100°C"), theme.critical());
        let clocks = clocks_fan(Some(2482), Some(1000), None, true, &theme);
        assert_eq!(color(&clocks, "2482M"), theme.clock());
        assert_eq!(color(&clocks, "1000M"), theme.main_fg());
    }

    #[test]
    fn zero_power_caps_fall_back_to_the_default_limit() {
        assert_eq!(effective_power_cap(0, 303), Some(303));
        assert_eq!(effective_power_cap(280, 303), Some(280));
        assert_eq!(effective_power_cap(0, 0), None);
    }

    #[test]
    fn unavailable_gpu_status_distinguishes_sleep_from_initialization_failure() {
        assert_eq!(unavailable_status(true), "sleeping");
        assert_eq!(unavailable_status(false), "telemetry unavailable");
        assert_eq!(
            unavailable_detail(true),
            "telemetry resumes when the device wakes"
        );
        assert_eq!(
            unavailable_detail(false),
            "telemetry initialization failed; retrying"
        );
    }

    #[test]
    fn gpu_names_are_shortened_for_the_layout() {
        assert_eq!(short_name("AMD Radeon Graphics"), "Radeon");
        assert!(short_name(&"x".repeat(40)).chars().count() <= 26);
    }
}
