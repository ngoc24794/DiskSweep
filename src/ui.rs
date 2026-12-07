use std::path::PathBuf;
use std::time::{Duration, Instant};

use cpui::{
    Align, App, AppControl, Appearance, Color, CursorIcon, IconName, Sort, Style, TableColumn,
    Theme, Tone, Ui,
};
use crossbeam_channel::{Receiver, unbounded};

use crate::cleaner;
use crate::disk::{self, format_bytes, format_count};
use crate::models::{
    CleanMode, CleanReport, DiskInfo, PriorityLevel, ScanCategory, ScanItem, ScanProgress,
};
use crate::scanner;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavSection {
    SmartScan,
    SystemJunk,
    DevCache,
    Downloads,
    History,
}

impl NavSection {
    fn title_vi(self) -> &'static str {
        match self {
            NavSection::SmartScan => "Quét thông minh",
            NavSection::SystemJunk => "Rác hệ thống",
            NavSection::DevCache => "Cache lập trình",
            NavSection::Downloads => "Tải xuống & Tệp lớn",
            NavSection::History => "Lịch sử dọn dẹp",
        }
    }

    fn icon(self) -> IconName {
        match self {
            NavSection::SmartScan => IconName::Sparkle,
            NavSection::SystemJunk => IconName::Cpu,
            NavSection::DevCache => IconName::Code,
            NavSection::Downloads => IconName::Download,
            NavSection::History => IconName::History,
        }
    }

    fn matches_category(self, cat: ScanCategory) -> bool {
        match self {
            NavSection::SmartScan => true,
            NavSection::SystemJunk => matches!(
                cat,
                ScanCategory::UserTemp
                    | ScanCategory::CrashDumps
                    | ScanCategory::BrowserCache
                    | ScanCategory::ShaderCache
            ),
            NavSection::DevCache => {
                matches!(cat, ScanCategory::DevCache | ScanCategory::ProjectDeps)
            }
            NavSection::Downloads => matches!(cat, ScanCategory::Downloads),
            NavSection::History => false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RealDeleteKind {
    RecycleBin,
    Permanent,
}

const REAL_DELETE_OPTIONS: [(RealDeleteKind, &str); 2] = [
    (RealDeleteKind::RecycleBin, "Chuyển vào Thùng rác"),
    (RealDeleteKind::Permanent, "Xoá vĩnh viễn"),
];

#[derive(Debug, Clone)]
struct HistoryEntry {
    index: usize,
    report: CleanReport,
}

fn build_sequoia_themes() -> (Theme, Theme) {
    let light = Theme {
        background: Color::hex(0xF7F8FA),
        foreground: Color::hex(0x0F172A),
        surface: Color::hex(0xFFFFFF),
        muted: Color::hex(0xF1F5F9),
        muted_foreground: Color::hex(0x5E6C84),
        border: Color::hex(0xE5E7EB),
        border_strong: Color::hex(0xCBD5E1),
        accent: Color::hex(0x4F46E5),
        accent_hover: Color::hex(0x4338CA),
        accent_active: Color::hex(0x3730A3),
        accent_foreground: Color::hex(0xFFFFFF),
        success: Color::hex(0x10B981),
        warning: Color::hex(0xF59E0B),
        danger: Color::hex(0xEF4444),
        danger_hover: Color::hex(0xDC2626),
        danger_active: Color::hex(0xB91C1C),
        radius: 8.0,
        radius_lg: 12.0,
        ..Theme::light()
    };

    let dark = Theme {
        background: Color::hex(0x0B0F19),
        foreground: Color::hex(0xF8FAFC),
        surface: Color::hex(0x111827),
        muted: Color::hex(0x161E2E),
        muted_foreground: Color::hex(0x94A3B8),
        border: Color::hex(0x1F2937),
        border_strong: Color::hex(0x374151),
        accent: Color::hex(0x6366F1),
        accent_hover: Color::hex(0x4F46E5),
        accent_active: Color::hex(0x4338CA),
        accent_foreground: Color::hex(0xFFFFFF),
        success: Color::hex(0x10B981),
        warning: Color::hex(0xF59E0B),
        danger: Color::hex(0xEF4444),
        danger_hover: Color::hex(0xDC2626),
        danger_active: Color::hex(0xB91C1C),
        radius: 8.0,
        radius_lg: 12.0,
        ..Theme::dark()
    };

    (light, dark)
}

pub struct DiskSweepApp {
    themes_initialized: bool,
    dark_mode: bool,
    active_nav: NavSection,
    priority_filter: Option<PriorityLevel>,

    disks: Vec<DiskInfo>,

    custom_dev_dir: String,
    scanning: bool,
    scan_started_at: Option<Instant>,
    scan_duration: Option<Duration>,
    scan_progress_fraction: f64,
    scan_total_categories: usize,
    scan_scanned_count: usize,
    scan_status_text: String,
    scan_rx: Option<Receiver<ScanProgress>>,

    items: Vec<ScanItem>,
    sort: Option<Sort>,

    dry_run: bool,
    real_delete_kind: RealDeleteKind,
    cleaning: bool,
    clean_rx: Option<Receiver<CleanReport>>,
    clean_report: Option<CleanReport>,
    history: Vec<HistoryEntry>,

    pending_confirm_count: usize,
    pending_confirm_bytes: u64,
    pending_confirm_files: u64,
}

impl DiskSweepApp {
    pub fn new() -> Self {
        Self {
            themes_initialized: false,
            dark_mode: false,
            active_nav: NavSection::SmartScan,
            priority_filter: None,
            disks: disk::list_disks(),
            custom_dev_dir: String::new(),
            scanning: false,
            scan_started_at: None,
            scan_duration: None,
            scan_progress_fraction: 0.0,
            scan_total_categories: 0,
            scan_scanned_count: 0,
            scan_status_text: "Nhấn \"Quét ngay\" để phân tích dung lượng rác trên Windows."
                .to_string(),
            scan_rx: None,
            items: Vec::new(),
            sort: Some(Sort::descending(4)),
            dry_run: true,
            real_delete_kind: RealDeleteKind::RecycleBin,
            cleaning: false,
            clean_rx: None,
            clean_report: None,
            history: Vec::new(),
            pending_confirm_count: 0,
            pending_confirm_bytes: 0,
            pending_confirm_files: 0,
        }
    }

    fn drain_channels(&mut self) {
        if let Some(ref rx) = self.scan_rx {
            let mut finished = false;
            while let Ok(msg) = rx.try_recv() {
                match msg {
                    ScanProgress::Started { total_categories } => {
                        self.scan_total_categories = total_categories.max(1);
                        self.scan_scanned_count = 0;
                        self.scan_progress_fraction = 0.05;
                        self.scan_status_text =
                            format!("Đang chuẩn bị quét {total_categories} hạng mục...");
                    }
                    ScanProgress::CategoryScanning {
                        category,
                        current_path,
                    } => {
                        self.scan_status_text = format!(
                            "Đang quét: {} ({})",
                            category.label_vi(),
                            current_path.display()
                        );
                    }
                    ScanProgress::ItemFound(item) => {
                        self.items.push(item);
                        self.scan_scanned_count += 1;
                        if self.scan_total_categories > 0 {
                            self.scan_progress_fraction = (self.scan_scanned_count as f64
                                / self.scan_total_categories as f64)
                                .clamp(0.05, 0.98);
                        }
                    }
                    ScanProgress::Completed {
                        duration,
                        total_items,
                        total_on_disk_bytes,
                    } => {
                        self.scanning = false;
                        self.scan_duration = Some(duration);
                        self.scan_progress_fraction = 1.0;
                        self.scan_status_text = format!(
                            "Hoàn tất quét trong {:.2} giây • {} hạng mục ({})",
                            duration.as_secs_f64(),
                            total_items,
                            format_bytes(total_on_disk_bytes)
                        );
                        finished = true;
                    }
                    ScanProgress::Error(err) => {
                        self.scan_status_text = format!("Cảnh báo quét: {err}");
                    }
                }
            }
            if finished {
                self.scan_rx = None;
                self.apply_sort();
            }
        }

        if let Some(ref rx) = self.clean_rx {
            if let Ok(report) = rx.try_recv() {
                self.cleaning = false;
                let entry_idx = self.history.len() + 1;
                self.history.insert(
                    0,
                    HistoryEntry {
                        index: entry_idx,
                        report: report.clone(),
                    },
                );
                self.clean_report = Some(report);
                self.clean_rx = None;
                self.disks = disk::list_disks();
            }
        }
    }

    fn apply_sort(&mut self) {
        let Some(sort) = self.sort else {
            return;
        };
        self.items.sort_by(|a, b| {
            let ord = match sort.column {
                1 => a.display_name.cmp(&b.display_name),
                2 => a.priority.cmp(&b.priority),
                3 => a.path.cmp(&b.path),
                4 => a.on_disk_bytes.cmp(&b.on_disk_bytes),
                5 => a.file_count.cmp(&b.file_count),
                _ => a.id.cmp(&b.id),
            };
            sort.order(ord)
        });
    }

    fn start_scan(&mut self, ui: &Ui<'_>) {
        self.items.clear();
        self.clean_report = None;
        self.scanning = true;
        self.scan_started_at = Some(Instant::now());
        self.scan_duration = None;
        self.scan_progress_fraction = 0.05;
        self.scan_status_text = "Đang khởi chạy luồng quét nền...".to_string();

        let trimmed = self.custom_dev_dir.trim();
        let custom_dir = if trimmed.is_empty() {
            None
        } else {
            Some(PathBuf::from(trimmed))
        };

        let (tx, rx) = unbounded();
        self.scan_rx = Some(rx);
        let waker = ui.waker();
        scanner::spawn_scan(custom_dir, tx, Box::new(move || waker.wake()));
    }

    fn start_clean(&mut self, ui: &Ui<'_>, mode: CleanMode) {
        let selected_items: Vec<ScanItem> = self
            .items
            .iter()
            .filter(|item| item.selected)
            .cloned()
            .collect();
        if selected_items.is_empty() {
            return;
        }

        self.cleaning = true;
        self.clean_report = None;
        let (tx, rx) = unbounded();
        self.clean_rx = Some(rx);
        let waker = ui.waker();
        cleaner::spawn_clean(selected_items, mode, tx, Box::new(move || waker.wake()));
    }

    fn selected_summary(&self) -> (usize, u64, u64) {
        let mut count = 0usize;
        let mut bytes = 0u64;
        let mut files = 0u64;
        for item in &self.items {
            if item.selected {
                count += 1;
                bytes += item.on_disk_bytes;
                files += item.file_count;
            }
        }
        (count, bytes, files)
    }

    fn filtered_indices(&self) -> Vec<usize> {
        self.items
            .iter()
            .enumerate()
            .filter(|(_, item)| {
                self.active_nav.matches_category(item.category)
                    && self
                        .priority_filter
                        .map_or(true, |p| item.priority == p)
            })
            .map(|(idx, _)| idx)
            .collect()
    }

    fn priority_counts_in_nav(&self) -> (usize, usize, usize) {
        let mut safe = 0usize;
        let mut medium = 0usize;
        let mut review = 0usize;
        for item in &self.items {
            if !self.active_nav.matches_category(item.category) {
                continue;
            }
            match item.priority {
                PriorityLevel::Safe => safe += 1,
                PriorityLevel::Medium => medium += 1,
                PriorityLevel::Review => review += 1,
            }
        }
        (safe, medium, review)
    }

    fn render_titlebar(&mut self, ui: &mut Ui<'_>) {
        let t = ui.theme();
        let maximized = ui.window_maximized();
        let dark = self.dark_mode;

        let close_hover = if dark {
            Color::hex(0x7F1D1D)
        } else {
            Color::hex(0xFEE2E2)
        };
        let close_fg_hover = if dark {
            Color::hex(0xFECACA)
        } else {
            Color::hex(0xDC2626)
        };
        let ctrl_hover = if dark {
            Color::hex(0x1E293B)
        } else {
            Color::hex(0xE2E8F0)
        };

        ui.row()
            .w_fill()
            .h(40)
            .bg_surface()
            .gap(0)
            .items_center()
            .children(|ui| {
                // Left brand segment aligned with 230px sidebar (draggable)
                ui.row()
                    .w(230)
                    .h_fill()
                    .bg(t.muted)
                    .px(16)
                    .gap(8)
                    .items_center()
                    .drag_window()
                    .children(|ui| {
                        ui.icon(IconName::Sparkle).size(18).text_color(t.accent);
                        ui.heading("DiskSweep");
                        ui.spacer();
                        ui.badge("v1.0").primary();
                    });

                // 1px vertical hairline divider continuing sidebar edge
                ui.container(Style::column().w(1).h_fill().bg(t.border));

                // Airy draggable middle area (no redundant text)
                ui.row()
                    .w_fill()
                    .h_fill()
                    .drag_window()
                    .children(|_ui| {});

                // Right window controls (outside drag_window)
                ui.row()
                    .h_fill()
                    .px(10)
                    .gap(4)
                    .items_center()
                    .children(|ui| {
                        let (_, min_resp) = ui
                            .row()
                            .w(32)
                            .h(26)
                            .rounded(6)
                            .items_center()
                            .hover(|s| s.bg(ctrl_hover))
                            .children_with_response(|ui| {
                                ui.spacer();
                                ui.icon(IconName::Minus).size(14).text_color(t.muted_foreground);
                                ui.spacer();
                            });
                        if min_resp.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if min_resp.clicked() {
                            ui.minimize_window();
                        }

                        let (_, max_resp) = ui
                            .row()
                            .w(32)
                            .h(26)
                            .rounded(6)
                            .items_center()
                            .hover(|s| s.bg(ctrl_hover))
                            .children_with_response(|ui| {
                                ui.spacer();
                                ui.icon(if maximized {
                                    IconName::Shrink
                                } else {
                                    IconName::Expand
                                })
                                .size(13)
                                .text_color(t.muted_foreground);
                                ui.spacer();
                            });
                        if max_resp.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if max_resp.clicked() {
                            ui.set_window_maximized(!maximized);
                        }

                        let (_, close_resp) = ui
                            .row()
                            .w(32)
                            .h(26)
                            .rounded(6)
                            .items_center()
                            .hover(|s| s.bg(close_hover))
                            .children_with_response(|ui| {
                                ui.spacer();
                                ui.icon(IconName::Close).size(14).text_color(t.muted_foreground);
                                ui.spacer();
                            });
                        let _ = close_fg_hover;
                        if close_resp.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if close_resp.clicked() {
                            ui.close_window();
                        }
                    });
            });
    }

    fn render_sidebar(&mut self, ui: &mut Ui<'_>) {
        let t = ui.theme();
        let dark = self.dark_mode;
        let sidebar_bg = t.muted;

        let active_bg = if dark {
            Color::hex(0x1E1B4B)
        } else {
            Color::hex(0xEEF2FF)
        };
        let active_fg = if dark {
            Color::hex(0xC7D2FE)
        } else {
            Color::hex(0x3730A3)
        };
        let active_hover_bg = if dark {
            Color::hex(0x272462)
        } else {
            Color::hex(0xE0E7FF)
        };
        let inactive_hover_bg = if dark {
            Color::hex(0x1E293B)
        } else {
            Color::hex(0xE2E8F0)
        };

        ui.container(Style::column().w(230).h_fill().bg(sidebar_bg).p(12).gap(12))
            .children(|ui| {
                // Left-aligned navigation items
                ui.column().w_fill().gap(4).children(|ui| {
                    let nav_items = [
                        NavSection::SmartScan,
                        NavSection::SystemJunk,
                        NavSection::DevCache,
                        NavSection::Downloads,
                        NavSection::History,
                    ];
                    for nav in nav_items {
                        let active = self.active_nav == nav;
                        let bg = if active { active_bg } else { sidebar_bg };
                        let hover_bg = if active {
                            active_hover_bg
                        } else {
                            inactive_hover_bg
                        };
                        let fg = if active {
                            active_fg
                        } else {
                            t.muted_foreground
                        };

                        let (_, resp) = ui
                            .row()
                            .w_fill()
                            .px(12)
                            .py(9)
                            .gap(10)
                            .items_center()
                            .rounded(8)
                            .bg(bg)
                            .hover(|s| s.bg(hover_bg))
                            .children_with_response(|ui| {
                                ui.icon(nav.icon()).size(16).text_color(fg);
                                ui.text(nav.title_vi()).text_color(fg);
                            });

                        if resp.hovered() {
                            ui.set_cursor(CursorIcon::Pointer);
                        }
                        if resp.clicked() {
                            self.active_nav = nav;
                            self.priority_filter = None;
                        }
                    }
                });

                ui.spacer();
                ui.separator();

                // Mini Disk Status Widget (full-width 198px track + contrasting fill)
                let mini_track_bg = if dark {
                    Color::hex(0x1E293B)
                } else {
                    Color::hex(0xE2E8F0)
                };
                ui.column().w_fill().px(4).gap(10).children(|ui| {
                    ui.text("Ổ đĩa").text_sm().muted();
                    for d in &self.disks {
                        let ratio = if d.total_bytes > 0 {
                            (d.used_bytes as f64 / d.total_bytes as f64).clamp(0.0, 1.0)
                        } else {
                            0.0
                        };
                        let fill_w = (198.0 * ratio as f32).round().max(6.0);
                        ui.column().w_fill().gap(4).children(|ui| {
                            ui.row().w_fill().items_center().children(|ui| {
                                ui.text(format_args!("{}", d.mount_point.display()))
                                    .text_sm();
                                ui.spacer();
                                ui.text(format_args!(
                                    "Trống {}",
                                    format_bytes(d.available_bytes)
                                ))
                                .text_sm()
                                .muted();
                            });
                            ui.row()
                                .w(198)
                                .h(6)
                                .rounded(99)
                                .bg(mini_track_bg)
                                .children(|ui| {
                                    ui.container(
                                        Style::row()
                                            .w(fill_w)
                                            .h(6)
                                            .rounded(99)
                                            .bg(t.accent),
                                    );
                                });
                        });
                    }
                });

                ui.separator();

                // Dark mode switch
                ui.row().w_fill().px(4).items_center().children(|ui| {
                    if ui.switch(&mut self.dark_mode, "Giao diện Tối").changed() {
                        ui.set_appearance(if self.dark_mode {
                            Appearance::Dark
                        } else {
                            Appearance::Light
                        });
                    }
                });
            });
    }

    fn render_header(&mut self, ui: &mut Ui<'_>) {
        ui.row().w_fill().items_center().gap(12).children(|ui| {
            ui.column().w_fill().gap(2).children(|ui| {
                ui.title(self.active_nav.title_vi());
                ui.text("Phát hiện tệp rác an toàn, đo đúng dung lượng thực trên đĩa (bỏ qua OneDrive Cloud-only)")
                    .muted()
                    .text_sm();
            });

            if ui
                .button("Làm mới")
                .icon(IconName::Refresh)
                .outline()
                .disabled(self.scanning || self.cleaning)
                .clicked()
            {
                self.disks = disk::list_disks();
            }

            if ui
                .button(if self.scanning {
                    "Đang quét..."
                } else {
                    "Quét ngay"
                })
                .icon(IconName::Search)
                .primary()
                .disabled(self.scanning || self.cleaning)
                .clicked()
            {
                self.start_scan(ui);
            }
        });
    }

    fn render_disk_overview_strip(&self, ui: &mut Ui<'_>) {
        let t = ui.theme();
        ui.row().w_fill().gap(12).children(|ui| {
            for d in &self.disks {
                let ratio = if d.total_bytes > 0 {
                    (d.used_bytes as f64 / d.total_bytes as f64).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let fs_label = if d.file_system.is_empty() {
                    "RAW".to_string()
                } else {
                    d.file_system.clone()
                };
                ui.card().w_fill().rounded(12).gap(8).children(|ui| {
                    ui.row().w_fill().items_center().gap(8).children(|ui| {
                        ui.icon(IconName::HardDrive).size(18).text_color(t.accent);
                        ui.heading(format_args!(
                            "{} ({})",
                            d.mount_point.display(),
                            fs_label
                        ));
                        ui.spacer();
                        ui.badge(format_args!("{:.0}% đã dùng", ratio * 100.0));
                    });
                    ui.progress(ratio).w_fill();
                    ui.row().w_fill().items_center().children(|ui| {
                        ui.text(format_args!(
                            "Đã dùng {} / {}",
                            format_bytes(d.used_bytes),
                            format_bytes(d.total_bytes)
                        ))
                        .text_sm();
                        ui.spacer();
                        ui.text(format_args!(
                            "Còn trống {}",
                            format_bytes(d.available_bytes)
                        ))
                        .muted()
                        .text_sm();
                    });
                });
            }
        });
    }

    fn render_filter_and_dev_bar(&mut self, ui: &mut Ui<'_>) {
        let (safe_cnt, med_cnt, rev_cnt) = self.priority_counts_in_nav();
        let dark = self.dark_mode;

        ui.row().w_fill().gap(8).items_center().children(|ui| {
            let chips = if dark {
                [
                    (
                        PriorityLevel::Safe,
                        format!("Mức 1 • An toàn ({safe_cnt})"),
                        Color::hex(0x10B981),
                        Color::hex(0x064E3B),
                        Color::hex(0xA7F3D0),
                        Color::hex(0x065F46),
                    ),
                    (
                        PriorityLevel::Medium,
                        format!("Mức 2 • Trung bình ({med_cnt})"),
                        Color::hex(0xF59E0B),
                        Color::hex(0x451A03),
                        Color::hex(0xFDE68A),
                        Color::hex(0x78350F),
                    ),
                    (
                        PriorityLevel::Review,
                        format!("Mức 3 • Cần xem kỹ ({rev_cnt})"),
                        Color::hex(0xEF4444),
                        Color::hex(0x450A0A),
                        Color::hex(0xFECACA),
                        Color::hex(0x7F1D1D),
                    ),
                ]
            } else {
                [
                    (
                        PriorityLevel::Safe,
                        format!("Mức 1 • An toàn ({safe_cnt})"),
                        Color::hex(0x10B981),
                        Color::hex(0xECFDF5),
                        Color::hex(0x065F46),
                        Color::hex(0xA7F3D0),
                    ),
                    (
                        PriorityLevel::Medium,
                        format!("Mức 2 • Trung bình ({med_cnt})"),
                        Color::hex(0xF59E0B),
                        Color::hex(0xFFFBEB),
                        Color::hex(0x92400E),
                        Color::hex(0xFDE68A),
                    ),
                    (
                        PriorityLevel::Review,
                        format!("Mức 3 • Cần xem kỹ ({rev_cnt})"),
                        Color::hex(0xEF4444),
                        Color::hex(0xFEF2F2),
                        Color::hex(0x991B1B),
                        Color::hex(0xFECACA),
                    ),
                ]
            };

            for (level, label, dot_color, bg, fg, inactive_border) in chips {
                let active = self.priority_filter == Some(level);
                let border_col = if active { dot_color } else { inactive_border };
                let border_w = if active { 1.5 } else { 1.0 };

                let (_, resp) = ui
                    .container(
                        Style::row()
                            .px(12)
                            .py(6)
                            .gap(7)
                            .items_center()
                            .rounded(999)
                            .bg(bg)
                            .border(border_w, border_col),
                    )
                    .children_with_response(|ui| {
                        ui.container(Style::row().w(7).h(7).rounded(4).bg(dot_color));
                        ui.text(&label).text_sm().text_color(fg);
                    });

                if resp.hovered() {
                    ui.set_cursor(CursorIcon::Pointer);
                }
                if resp.clicked() {
                    self.priority_filter = if active { None } else { Some(level) };
                }
            }

            ui.spacer();

            ui.text_input(&mut self.custom_dev_dir)
                .w(300)
                .placeholder("Thư mục dự án quét node_modules / .venv...");
        });
    }

    fn render_scanning_banner(&self, ui: &mut Ui<'_>) {
        if !self.scanning {
            return;
        }
        let t = ui.theme();
        let elapsed = self
            .scan_started_at
            .map(|s| s.elapsed().as_secs_f64())
            .unwrap_or(0.0);

        ui.card().w_fill().rounded(12).gap(8).children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.icon(IconName::Search).size(16).text_color(t.accent);
                ui.text(format_args!(
                    "{} • {:.2}s",
                    self.scan_status_text, elapsed
                ));
                ui.spacer();
                ui.badge(format_args!("{} mục", self.items.len())).primary();
            });
            ui.progress(self.scan_progress_fraction).w_fill();
        });
    }

    fn render_cleanup_result_banner(&mut self, ui: &mut Ui<'_>) {
        let Some(report) = self.clean_report.clone() else {
            return;
        };
        let t = ui.theme();
        let (mode_label, mode_tone) = match report.mode {
            Some(CleanMode::DryRun) => ("Mô phỏng (Dry-run)", Tone::Accent),
            Some(CleanMode::RecycleBin) => ("Thùng rác", Tone::Success),
            Some(CleanMode::Permanent) => ("Xoá vĩnh viễn", Tone::Danger),
            None => ("Không rõ", Tone::Neutral),
        };

        ui.card().w_fill().rounded(12).gap(6).children(|ui| {
            ui.row().w_fill().items_center().gap(8).children(|ui| {
                ui.icon(IconName::Success).size(18).text_color(t.success);
                ui.heading(format_args!(
                    "Đã giải phóng {} ({} tệp) • Đã bỏ qua {} tệp đang bị khoá",
                    format_bytes(report.bytes_freed),
                    format_count(report.files_deleted),
                    format_count(report.files_skipped)
                ));
                ui.badge(mode_label).tone(mode_tone);
                ui.spacer();
                if ui.button("Đóng").small().ghost().clicked() {
                    self.clean_report = None;
                }
            });
            for err in report.errors.iter().take(3) {
                ui.text(format_args!("• {err}")).muted().text_sm();
            }
        });
    }

    fn render_results_table_card(&mut self, ui: &mut Ui<'_>) {
        let filtered = self.filtered_indices();
        let t = ui.theme();
        let dark = self.dark_mode;
        let has_any_items = !self.items.is_empty();

        ui.column()
            .fill()
            .bg_surface()
            .bordered()
            .rounded(12)
            .p(14)
            .gap(10)
            .children(|ui| {
                // Metadata strip inside table card
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text(&self.scan_status_text).muted().text_sm();
                    ui.spacer();
                    if ui.button("Chọn Mức 1 (An toàn)").small().outline().clicked() {
                        for item in &mut self.items {
                            item.selected = item.priority == PriorityLevel::Safe;
                        }
                    }
                    if ui.button("Bỏ chọn tất cả").small().ghost().clicked() {
                        for item in &mut self.items {
                            item.selected = false;
                        }
                    }
                });

                if filtered.is_empty() && !self.scanning {
                    let badge_bg = if dark {
                        Color::hex(0x1E1B4B)
                    } else {
                        Color::hex(0xEEF2FF)
                    };
                    ui.column().fill().items_center().gap(10).children(|ui| {
                        ui.spacer();
                        ui.container(
                            Style::row()
                                .w(52)
                                .h(52)
                                .rounded(26)
                                .bg(badge_bg)
                                .items_center(),
                        )
                        .children(|ui| {
                            ui.spacer();
                            ui.icon(IconName::Sparkle).size(24).text_color(t.accent);
                            ui.spacer();
                        });
                        ui.heading(if has_any_items {
                            "Không có hạng mục nào khớp bộ lọc"
                        } else {
                            "Sẵn sàng phân tích ổ đĩa"
                        });
                        ui.text(if has_any_items {
                            "Hãy bỏ chọn bộ lọc mức ưu tiên hoặc chuyển sang mục khác ở thanh bên trái."
                        } else {
                            "Nhấn nút \"Quét ngay\" ở góc trên bên phải để kiểm tra các hạng mục rác an toàn."
                        })
                        .muted()
                        .text_sm();
                        ui.spacer();
                    });
                } else {
                    let columns = [
                        TableColumn::new("Chọn").w(52),
                        TableColumn::new("Hạng mục").w(220).sortable(),
                        TableColumn::new("Mức ưu tiên").w(150).sortable(),
                        TableColumn::new("Đường dẫn").w_fill().sortable(),
                        TableColumn::new("Dung lượng thực")
                            .w(130)
                            .align(Align::End)
                            .sortable(),
                        TableColumn::new("Số tệp")
                            .w(105)
                            .align(Align::End)
                            .sortable(),
                    ];

                    let table = ui
                        .table(&columns, filtered.len())
                        .row_height(38)
                        .h_fill()
                        .sort(&mut self.sort)
                        .show(|row, visible_idx| {
                            let real_idx = filtered[visible_idx];
                            let item = &mut self.items[real_idx];
                            row.cell(|ui| {
                                ui.checkbox(&mut item.selected, "");
                            });
                            row.text(&item.display_name);
                            row.cell(|ui| {
                                let tone = match item.priority {
                                    PriorityLevel::Safe => Tone::Success,
                                    PriorityLevel::Medium => Tone::Warning,
                                    PriorityLevel::Review => Tone::Danger,
                                };
                                ui.badge(item.priority.label_vi()).tone(tone);
                            });
                            row.text(item.path.display()).mono().muted();
                            row.text(format_bytes(item.on_disk_bytes)).mono();
                            row.text(format_args!("{} tệp", format_count(item.file_count)))
                                .muted()
                                .mono();
                        });

                    if table.sort_changed() {
                        self.apply_sort();
                    }
                }
            });
    }

    fn render_sticky_bottom_bar(&mut self, ui: &mut Ui<'_>) {
        let (sel_count, sel_bytes, sel_files) = self.selected_summary();
        let t = ui.theme();

        ui.row()
            .w_fill()
            .bg_surface()
            .bordered()
            .rounded(12)
            .px(20)
            .py(14)
            .items_center()
            .gap(14)
            .children(|ui| {
                ui.column().gap(2).children(|ui| {
                    ui.heading(format_args!(
                        "Dự kiến giải phóng: {}",
                        format_bytes(sel_bytes)
                    ));
                    ui.text(format_args!(
                        "{sel_count} hạng mục • {} tệp đã chọn",
                        format_count(sel_files)
                    ))
                    .muted()
                    .text_sm();
                });

                ui.spacer();

                if self.dry_run {
                    ui.icon(IconName::Shield).size(15).text_color(t.success);
                }
                ui.switch(&mut self.dry_run, "Chế độ mô phỏng (Dry-run)");

                if !self.dry_run {
                    ui.select(&mut self.real_delete_kind, &REAL_DELETE_OPTIONS);
                }

                if self.dry_run {
                    if ui
                        .button(if self.cleaning {
                            "Đang mô phỏng..."
                        } else {
                            "Chạy mô phỏng"
                        })
                        .icon(IconName::Play)
                        .primary()
                        .disabled(sel_count == 0 || self.cleaning || self.scanning)
                        .clicked()
                    {
                        self.start_clean(ui, CleanMode::DryRun);
                    }
                } else if ui
                    .button(if self.cleaning {
                        "Đang dọn dẹp..."
                    } else {
                        "Dọn dẹp ngay"
                    })
                    .icon(IconName::Trash)
                    .danger()
                    .disabled(sel_count == 0 || self.cleaning || self.scanning)
                    .clicked()
                {
                    self.pending_confirm_count = sel_count;
                    self.pending_confirm_bytes = sel_bytes;
                    self.pending_confirm_files = sel_files;
                    ui.open_dialog("confirm_clean");
                }
            });

        let (confirm_btn_label, dest_desc) = match self.real_delete_kind {
            RealDeleteKind::RecycleBin => (
                "Chuyển vào Thùng rác",
                "chuyển vào Thùng rác Windows (Recycle Bin)",
            ),
            RealDeleteKind::Permanent => (
                "Xoá vĩnh viễn",
                "XOÁ VĨNH VIỄN khỏi ổ đĩa (không thể khôi phục)",
            ),
        };

        let dlg = ui
            .alert_dialog(
                "confirm_clean",
                format!("Xác nhận dọn dẹp {} hạng mục?", self.pending_confirm_count),
            )
            .description(format!(
                "Tổng dung lượng {} ({} tệp) sẽ được {}. Các tệp đang được mở sẽ tự động bỏ qua an toàn.",
                format_bytes(self.pending_confirm_bytes),
                format_count(self.pending_confirm_files),
                dest_desc
            ))
            .cancel("Huỷ")
            .confirm(confirm_btn_label)
            .danger();

        if dlg.confirmed() {
            let mode = match self.real_delete_kind {
                RealDeleteKind::RecycleBin => CleanMode::RecycleBin,
                RealDeleteKind::Permanent => CleanMode::Permanent,
            };
            self.start_clean(ui, mode);
        }
    }

    fn render_history_view(&self, ui: &mut Ui<'_>) {
        ui.column()
            .fill()
            .bg_surface()
            .bordered()
            .rounded(12)
            .p(16)
            .gap(10)
            .children(|ui| {
                if self.history.is_empty() {
                    ui.column().fill().items_center().gap(8).children(|ui| {
                        let muted_fg = ui.theme().muted_foreground;
                        ui.spacer();
                        ui.icon(IconName::History)
                            .size(28)
                            .text_color(muted_fg);
                        ui.heading("Chưa có lịch sử dọn dẹp");
                        ui.text("Các lượt mô phỏng hoặc xoá trong phiên hiện tại sẽ hiển thị tại đây.")
                            .muted()
                            .text_sm();
                        ui.spacer();
                    });
                } else {
                    ui.scroll().fill().gap(10).children(|ui| {
                        for entry in &self.history {
                            let (mode_label, tone) = match entry.report.mode {
                                Some(CleanMode::DryRun) => ("Mô phỏng (Dry-run)", Tone::Accent),
                                Some(CleanMode::RecycleBin) => ("Thùng rác", Tone::Success),
                                Some(CleanMode::Permanent) => ("Xoá vĩnh viễn", Tone::Danger),
                                None => ("Không rõ", Tone::Neutral),
                            };
                            ui.card().w_fill().rounded(10).gap(4).children(|ui| {
                                ui.row().w_fill().items_center().gap(8).children(|ui| {
                                    ui.heading(format_args!("Lần #{}", entry.index));
                                    ui.badge(mode_label).tone(tone);
                                    ui.spacer();
                                    ui.text(format_args!(
                                        "Giải phóng {}",
                                        format_bytes(entry.report.bytes_freed)
                                    ));
                                });
                                ui.text(format_args!(
                                    "{} hạng mục • {} tệp đã xử lý • {} tệp bỏ qua",
                                    entry.report.items_processed,
                                    format_count(entry.report.files_deleted),
                                    format_count(entry.report.files_skipped)
                                ))
                                .muted()
                                .text_sm();
                            });
                        }
                    });
                }
            });
    }
}

impl App for DiskSweepApp {
    fn update(&mut self, _app: &mut AppControl<'_>) {
        self.drain_channels();
    }

    fn ui(&mut self, ui: &mut Ui<'_>) {
        if !self.themes_initialized {
            let (light, dark) = build_sequoia_themes();
            ui.set_themes(light, dark);
            ui.set_appearance(if self.dark_mode {
                Appearance::Dark
            } else {
                Appearance::Light
            });
            self.themes_initialized = true;
        }

        self.drain_channels();

        if self.scanning {
            ui.request_repaint_after(Duration::from_millis(80));
        }

        let t = ui.theme();
        let border_color = t.border;
        let bg_color = t.background;
        let outer_radius = if ui.window_maximized() { 0.0 } else { 10.0 };

        ui.container(
            Style::column()
                .fill()
                .rounded(outer_radius)
                .overflow_hidden()
                .bg(bg_color)
                .border(1, border_color)
                .gap(0),
        )
        .children(|ui| {
            self.render_titlebar(ui);
            ui.container(Style::row().w_fill().h(1).bg(border_color));
            ui.row().fill().gap(0).children(|ui| {
                self.render_sidebar(ui);
                ui.container(Style::column().w(1).h_fill().bg(border_color));
                ui.column().fill().p(24).gap(16).children(|ui| {
                    self.render_header(ui);
                    if self.active_nav == NavSection::History {
                        self.render_history_view(ui);
                    } else {
                        if self.active_nav == NavSection::SmartScan {
                            self.render_disk_overview_strip(ui);
                        }
                        self.render_filter_and_dev_bar(ui);
                        self.render_scanning_banner(ui);
                        self.render_cleanup_result_banner(ui);
                        self.render_results_table_card(ui);
                        self.render_sticky_bottom_bar(ui);
                    }
                });
            });
        });
    }
}
