use libamdgpu_top::AMDGPU::MetricsInfo;
use ratatui::Frame;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{App, GpuDevice, GpuMemory, MemPool, Section};
use crate::gauge::{self, BlockStyle, Kind};
use crate::history::History;
use crate::theme::{SectionBox, Theme, UtilKind};

use super::{render_bar, section_block, stack};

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
        let mut device_line = vec![Span::styled(
            format!(" {} ", gpu.device_path.pci),
            Style::default().fg(app.theme.graph_text()),
        )];
        device_line.push(Span::styled(
            if a.device_info.is_apu { "APU" } else { "dGPU" },
            Style::default().fg(app.theme.proc_misc()),
        ));
        if let Some(link) = pcie_link_text(max_pcie_link) {
            device_line.push(Span::styled(
                format!(" {link}"),
                Style::default().fg(app.theme.graph_text()),
            ));
        }
        f.render_widget(Paragraph::new(Line::from(device_line)), left[1]);
        // line 2: power + edge temperature + memory temperature
        let thermal_spans = gpu_thermal_metrics(a)
            .into_iter()
            .enumerate()
            .map(|(index, metric)| {
                let prefix = if index == 0 { " " } else { "  " };
                match metric {
                    ThermalMetric::Power(text) => Span::styled(
                        format!("{prefix}{text}"),
                        Style::default().fg(app.theme.power()),
                    ),
                    ThermalMetric::Temperature(text) => Span::styled(
                        format!("{prefix}{text}"),
                        Style::default().fg(app.theme.temp().sample(0.5)),
                    ),
                }
            })
            .collect::<Vec<_>>();
        f.render_widget(Paragraph::new(Line::from(thermal_spans)), left[2]);
        // line 3: clocks + fan
        let (sclk_s, mclk_s, fan_s) = gpu_clocks_fan(a);
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(
                    format!(" {sclk_s} "),
                    Style::default().fg(app.theme.clock()),
                ),
                Span::styled(
                    format!(" {mclk_s} "),
                    Style::default().fg(app.theme.clock()),
                ),
                Span::styled(fan_s, Style::default().fg(app.theme.fan())),
            ])),
            left[3],
        );
        // line 4: memory-controller utilization and/or SoC DRAM throughput
        let bandwidth = gpu_memory_bandwidth(a);
        if !bandwidth.is_empty() {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    format!(" {bandwidth}"),
                    Style::default().fg(app.theme.bandwidth()),
                ))),
                left[4],
            );
        }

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
            let label = format!("{:<label_width$}", pool.label);
            let value = format!(
                "{} / {}",
                fmt_bytes(pool.used_bytes),
                fmt_bytes(pool.total_bytes)
            );
            Paragraph::new(gauge::bar(
                gauge::Bar::new(&label, Some(pool.percent), width, Kind::Mem)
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
            Paragraph::new(Line::from(Span::styled(
                "GPU util",
                Style::default().fg(theme.gpu().sample(0.6)),
            ))),
            gpu_label,
        );
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(
                memory_graph_label(&self.memory),
                Style::default().fg(theme.used().sample(0.6)),
            ))),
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
        Paragraph::new(Line::from(Span::styled(
            format!(" {}", gpu.device_path.pci),
            Style::default().fg(app.theme.graph_text()),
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

#[derive(Debug, PartialEq, Eq)]
enum ThermalMetric {
    Power(String),
    Temperature(String),
}

fn gpu_thermal_metrics(a: &libamdgpu_top::app::AppAmdgpuTop) -> Vec<ThermalMetric> {
    let Some(sensors) = a.stat.sensors.as_ref() else {
        return Vec::new();
    };

    thermal_metrics(
        sensors.any_hwmon_power().map(|power| power.value),
        sensors
            .power_cap
            .as_ref()
            .and_then(|cap| effective_power_cap(cap.current, cap.default)),
        sensors
            .edge_temp
            .as_ref()
            .map(|temperature| temperature.current),
        sensors
            .memory_temp
            .as_ref()
            .map(|temperature| temperature.current),
    )
}

fn thermal_metrics(
    power_watts: Option<u32>,
    cap_watts: Option<u32>,
    gpu_temperature: Option<i64>,
    memory_temperature: Option<i64>,
) -> Vec<ThermalMetric> {
    let mut metrics = Vec::with_capacity(3);
    if let Some(power_watts) = power_watts {
        metrics.push(ThermalMetric::Power(power_text(
            Some(power_watts),
            cap_watts,
        )));
    }
    if let Some(temperature) = gpu_temperature {
        metrics.push(ThermalMetric::Temperature(format!("GPU {temperature}°C")));
    }
    if let Some(temperature) = memory_temperature {
        metrics.push(ThermalMetric::Temperature(format!("MEM {temperature}°C")));
    }
    metrics
}

fn effective_power_cap(current_watts: u32, default_watts: u32) -> Option<u32> {
    [current_watts, default_watts]
        .into_iter()
        .find(|watts| *watts > 0)
}

fn power_text(average_watts: Option<u32>, cap_watts: Option<u32>) -> String {
    match (average_watts, cap_watts) {
        (Some(average), Some(cap)) => format!("{average}/{cap}W"),
        (Some(average), None) => format!("{average}W"),
        _ => "  -".into(),
    }
}

fn gpu_clocks_fan(a: &libamdgpu_top::app::AppAmdgpuTop) -> (String, String, String) {
    let Some(s) = a.stat.sensors.as_ref() else {
        return (
            "sclk -".into(),
            "mclk -".into(),
            fan_text(None, a.device_info.is_apu),
        );
    };
    let sclk = s
        .sclk
        .map_or("sclk -".into(), |value| format!("sclk {value}M"));
    let mclk = s
        .mclk
        .map_or("mclk -".into(), |value| format!("mclk {value}M"));
    let fan = fan_text(s.fan_rpm, a.device_info.is_apu);
    (sclk, mclk, fan)
}

/// APUs have no fan of their own; the CPU section shows the system fan.
fn fan_text(rpm: Option<u32>, is_apu: bool) -> String {
    match rpm {
        Some(rpm) => format!("fan {rpm}r"),
        None if is_apu => String::new(),
        None => "fan -".into(),
    }
}

fn gpu_memory_bandwidth(a: &libamdgpu_top::app::AppAmdgpuTop) -> String {
    let (dram_reads, dram_writes) = a.stat.metrics.as_ref().map_or((None, None), |metrics| {
        (
            metrics.get_average_dram_reads(),
            metrics.get_average_dram_writes(),
        )
    });

    memory_bandwidth_text(a.stat.activity.umc, dram_reads, dram_writes)
}

fn memory_bandwidth_text(
    umc_percent: Option<u16>,
    dram_reads_mb_s: Option<u16>,
    dram_writes_mb_s: Option<u16>,
) -> String {
    let utilization = supported_metric(umc_percent).map(|percent| format!("MBW {percent}%"));

    let reads = supported_metric(dram_reads_mb_s);
    let writes = supported_metric(dram_writes_mb_s);
    let throughput = (reads.is_some() || writes.is_some()).then(|| {
        let reads = reads.map_or("-".into(), fmt_bandwidth_rate);
        let writes = writes.map_or("-".into(), fmt_bandwidth_rate);
        format!("DRAM R{reads} W{writes}")
    });

    match (utilization, throughput) {
        (Some(utilization), Some(throughput)) => format!("{utilization} | {throughput}"),
        (Some(utilization), None) => utilization,
        (None, Some(throughput)) => throughput,
        (None, None) => String::new(),
    }
}

fn supported_metric(value: Option<u16>) -> Option<u16> {
    value.filter(|value| *value != u16::MAX)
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

fn fmt_bytes(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;
    if bytes >= GIB {
        format!("{:.1}G", bytes as f64 / GIB as f64)
    } else {
        format!("{}M", bytes / MIB)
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
        ThermalMetric, UsagePanel, effective_power_cap, fan_text, fmt_bandwidth_rate, fmt_bytes,
        memory_bandwidth_text, pcie_link_text, power_text, short_name, thermal_metrics,
        unavailable_detail, unavailable_status,
    };

    #[test]
    fn only_discrete_gpus_show_a_missing_fan() {
        assert_eq!(fan_text(Some(1200), false), "fan 1200r");
        assert_eq!(fan_text(None, false), "fan -");
        assert_eq!(fan_text(None, true), "");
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
    fn bandwidth_combines_memory_utilization_and_dram_throughput() {
        assert_eq!(
            memory_bandwidth_text(Some(42), Some(10_860), Some(5_257)),
            "MBW 42% | DRAM R10.9G/s W5.3G/s"
        );
        assert_eq!(memory_bandwidth_text(Some(42), None, None), "MBW 42%");
    }

    #[test]
    fn bandwidth_falls_back_to_dram_throughput() {
        assert_eq!(
            memory_bandwidth_text(None, Some(10_860), Some(5_257)),
            "DRAM R10.9G/s W5.3G/s"
        );
        assert_eq!(
            memory_bandwidth_text(None, Some(890), Some(0)),
            "DRAM R890M/s W0M/s"
        );
        assert_eq!(fmt_bandwidth_rate(999), "999M/s");
        assert_eq!(fmt_bandwidth_rate(1_000), "1.0G/s");
    }

    #[test]
    fn bandwidth_handles_unsupported_metrics() {
        assert_eq!(memory_bandwidth_text(None, None, None), "");
        assert_eq!(
            memory_bandwidth_text(None, Some(u16::MAX), Some(u16::MAX)),
            ""
        );
        assert_eq!(
            memory_bandwidth_text(None, Some(u16::MAX), Some(512)),
            "DRAM R- W512M/s"
        );
    }

    #[test]
    fn thermal_metrics_are_power_first_and_omit_missing_values() {
        assert_eq!(
            thermal_metrics(Some(57), Some(303), Some(45), Some(70)),
            vec![
                ThermalMetric::Power("57/303W".into()),
                ThermalMetric::Temperature("GPU 45°C".into()),
                ThermalMetric::Temperature("MEM 70°C".into()),
            ]
        );
        assert_eq!(
            thermal_metrics(None, None, None, Some(70)),
            vec![ThermalMetric::Temperature("MEM 70°C".into())]
        );
        assert!(thermal_metrics(None, None, None, None).is_empty());
    }

    #[test]
    fn zero_power_caps_fall_back_to_the_default_limit() {
        assert_eq!(effective_power_cap(0, 303), Some(303));
        assert_eq!(effective_power_cap(280, 303), Some(280));
        assert_eq!(effective_power_cap(0, 0), None);
        assert_eq!(power_text(Some(9), Some(303)), "9/303W");
        assert_eq!(power_text(None, Some(303)), "  -");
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
