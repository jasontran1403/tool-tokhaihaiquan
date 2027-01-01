//! Patch 37.63: Layout dành riêng cho role WORKER.
//!
//! WORKER là người xử lý batch cho TẤT CẢ user:
//!  - Mặc định trạng thái IDLE (Dừng). Bấm "▶ Start" → scheduler bắt đầu.
//!  - Scheduler scan 30 phút/lần. Tại mỗi mốc:
//!      * Load invoice CỦA MỌI USER có status = Uploaded (chưa xử lý AI).
//!      * Gọi AI batch (XK + NK song song).
//!      * Sau khi AI xong → lọc ra invoice NOT Warning → chạy ECUS automation.
//!      * Invoice Warning chỉ dừng ở Ready (USER verify thủ công rồi mới tạo).
//!  - 1 JOB tại 1 thời điểm. Nếu scan 10:00 còn chạy đến 10:49 → chờ mốc 10:50.
//!    (nếu quá mốc tiếp theo thì lấy mốc kế).
//!  - Bấm "⏹ Stop" → về Idle. Không tick nữa cho đến khi bấm Start lại.
//!
//! WORKER KHÔNG upload hồ sơ (role USER upload). WORKER chỉ XỬ LÝ.
//!
//! Hiển thị:
//!  - Thẻ lớn ở trên: trạng thái scheduler (IDLE/RUNNING/SLEEPING) + nút Start/Stop.
//!  - Bảng invoice (read-only, không checkbox, không nút per-row) với filter.
//!  - Log + status bar như admin.

use crate::app::ToKhaiApp;
use crate::models::*;
use egui::{Color32, RichText};
use egui_extras::{Column, TableBuilder};

// Patch 37.63.11: Side padding + border chuẩn cho WORKER.
const SIDE_PAD_W: f32 = 20.0;
const BTN_H_W: f32 = 30.0;

fn padded_frame_w(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::default()
        .inner_margin(egui::Margin::symmetric(SIDE_PAD_W, 8.0_f32))
        .fill(ctx.style().visuals.panel_fill)
}

fn apply_uniform_style_w(ui: &mut egui::Ui) {
    let visuals = ui.visuals_mut();
    let border = if visuals.dark_mode {
        Color32::from_rgb(60, 70, 85)
    } else {
        Color32::from_rgb(200, 206, 215)
    };
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, border);
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.5_f32, Color32::from_rgb(130, 170, 230));
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.5_f32, Color32::from_rgb(90, 160, 230));
    ui.spacing_mut().interact_size.y = BTN_H_W;
    ui.spacing_mut().button_padding = egui::vec2(10.0_f32, 6.0_f32);
}

pub fn render(app: &mut ToKhaiApp, ctx: &egui::Context) {
    // Patch 37.63.11: Bỏ header "🛃 Tool nhập..." + "Thêm folder" + summary.
    // Chỉ 1 top panel compact: Theme + User + Logout + Filter + Search.
    egui::TopBottomPanel::top("worker_topbar")
        .frame(padded_frame_w(ctx))
        .exact_height(50.0_f32)
        .show(ctx, |ui| {
            apply_uniform_style_w(ui);
            render_worker_toolbar(app, ui);
        });

    // Patch 37.63.34: panel height vừa card (~74px) + symmetric 8px top/bottom.
    // Trước đây 96 làm card nằm top, dư space bottom.
    egui::TopBottomPanel::top("worker_control")
        .frame(egui::Frame::default()
            .inner_margin(egui::Margin::symmetric(SIDE_PAD_W, 8.0_f32))
            .fill(ctx.style().visuals.panel_fill))
        .exact_height(78.0_f32)
        .show(ctx, |ui| {
            apply_uniform_style_w(ui);
            render_scheduler_card(app, ui);
        });

    egui::TopBottomPanel::bottom("worker_status")
        .frame(egui::Frame::default()
            .inner_margin(egui::Margin { left: SIDE_PAD_W, right: SIDE_PAD_W,
                                         top: 6.0_f32, bottom: 10.0_f32 })
            .fill(ctx.style().visuals.panel_fill))
        .exact_height(44.0_f32)
        .show(ctx, |ui| {
            apply_uniform_style_w(ui);
            render_worker_status_bar(app, ui);
        });

    egui::TopBottomPanel::bottom("worker_log")
        .frame(padded_frame_w(ctx))
        .resizable(true)
        .default_height(160.0_f32).min_height(90.0_f32)
        .show(ctx, |ui| {
            apply_uniform_style_w(ui);
            app.ui_log(ui);
        });

    egui::CentralPanel::default()
        .frame(egui::Frame::default()
            .inner_margin(egui::Margin::symmetric(SIDE_PAD_W, 4.0_f32))
            .fill(ctx.style().visuals.panel_fill))
        .show(ctx, |ui| {
            apply_uniform_style_w(ui);
            if !app.active_jobs_is_empty() {
                app.ui_active_card(ui);
                ui.add_space(4.0_f32);
            }
            render_worker_table(app, ui);
        });

    app.ui_job_session_modal(ctx);
    app.ui_ecus_not_running_popup(ctx);
    app.ui_ecus_version_unsupported_popup(ctx);
    app.ui_view_data(ctx);
    app.ui_toast(ctx);
    // Patch 37.63.35: popup cấu hình scheduler Bắt đầu.
    ui_scheduler_setup_dialog(app, ctx);
}

/// Patch 37.63.35: popup cấu hình scheduler Bắt đầu — 2 input (delay, start_min).
fn ui_scheduler_setup_dialog(app: &mut ToKhaiApp, ctx: &egui::Context) {
    // Avoid holding mutable borrow of app across UI closure
    let is_open = app.scheduler_setup_dialog.is_some();
    if !is_open { return; }

    let mut open_flag = true;
    let mut confirm: Option<(u32, u32)> = None;
    let mut cancel = false;

    // Clone current input values
    let (mut delay_str, mut start_str, mut err_opt) = app.scheduler_setup_dialog
        .clone()
        .unwrap_or((String::from("30"), String::from("0"), None));

    egui::Window::new("▶ Cấu hình Scheduler")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0_f32, 0.0_f32])
        .open(&mut open_flag)
        .show(ctx, |ui| {
            apply_uniform_style_w(ui);
            ui.set_min_width(380.0_f32);
            ui.add_space(6.0_f32);
            ui.label(RichText::new("Thiết lập chu kỳ quét tự động").size(14.5).strong());
            ui.add_space(4.0_f32);
            ui.label(RichText::new(
                "Scheduler sẽ quét hồ sơ 'Chờ tạo tờ khai' theo chu kỳ bên dưới, \
                 chạy AI + ECUS tự động, sau đó chờ mốc kế tiếp."
            ).size(12.0).color(Color32::from_rgb(140, 150, 170)));
            ui.add_space(12.0_f32);

            egui::Grid::new("scheduler_setup_grid")
                .num_columns(2)
                .spacing([14.0_f32, 10.0_f32])
                .show(ui, |ui| {
                    ui.label(RichText::new("Chu kỳ quét (phút)").size(13.0).strong());
                    ui.add(egui::TextEdit::singleline(&mut delay_str)
                        .desired_width(100.0_f32)
                        .vertical_align(egui::Align::Center)
                        .hint_text("5-120"));
                    ui.end_row();

                    ui.label(RichText::new("Mốc phút bắt đầu").size(13.0).strong());
                    ui.add(egui::TextEdit::singleline(&mut start_str)
                        .desired_width(100.0_f32)
                        .vertical_align(egui::Align::Center)
                        .hint_text("0-59"));
                    ui.end_row();
                });

            ui.add_space(4.0_f32);
            ui.label(RichText::new(
                "VD: chu kỳ 30 + mốc 0 → quét lúc :00 và :30 mỗi giờ.\n\
                 VD: chu kỳ 15 + mốc 5 → quét lúc :05, :20, :35, :50."
            ).size(11.5).color(Color32::from_rgb(130, 140, 160)).italics());

            if let Some(ref err) = err_opt {
                ui.add_space(6.0_f32);
                ui.label(RichText::new(format!("⚠ {}", err))
                    .size(12.5).color(Color32::from_rgb(230, 100, 100)));
            }

            ui.add_space(12.0_f32);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(
                        RichText::new("Hủy").size(13.5).color(Color32::WHITE))
                        .fill(Color32::from_rgb(90, 95, 110))
                        .min_size(egui::vec2(90.0_f32, 32.0_f32))
                        .rounding(6.0_f32))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked() { cancel = true; }

                ui.add_space(6.0_f32);

                if ui.add(egui::Button::new(
                        RichText::new("▶ Bắt đầu").size(13.5).color(Color32::WHITE).strong())
                        .fill(Color32::from_rgb(34, 139, 94))
                        .min_size(egui::vec2(120.0_f32, 32.0_f32))
                        .rounding(6.0_f32))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    match (delay_str.trim().parse::<u32>(), start_str.trim().parse::<u32>()) {
                        (Ok(d), Ok(s)) if (5..=120).contains(&d) && s < 60 => {
                            confirm = Some((d, s));
                        }
                        (Err(_), _) | (_, Err(_)) => {
                            err_opt = Some("Giá trị phải là số nguyên".to_string());
                        }
                        (Ok(d), _) if !(5..=120).contains(&d) => {
                            err_opt = Some("Chu kỳ phải trong khoảng 5-120 phút".to_string());
                        }
                        (_, Ok(s)) if s >= 60 => {
                            err_opt = Some("Mốc phút phải trong khoảng 0-59".to_string());
                        }
                        _ => { err_opt = Some("Giá trị không hợp lệ".to_string()); }
                    }
                }
            });
            ui.add_space(4.0_f32);
        });

    // Apply changes back
    if let Some((d, s)) = confirm {
        app.action_scheduler_start_confirmed(d, s);
    } else if cancel || !open_flag {
        app.scheduler_setup_dialog = None;
    } else {
        // Update input state (user typing)
        app.scheduler_setup_dialog = Some((delay_str, start_str, err_opt));
    }
}

/// Patch 37.63.11: Toolbar WORKER — Logout + User + Theme + Filter + Search
fn render_worker_toolbar(app: &mut ToKhaiApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("⚙ WORKER Dashboard")
            .size(13.5).strong().color(Color32::from_rgb(140, 100, 220)));
        ui.separator();
        // Patch 37.63.33: nút Reset selection-based. Disabled nếu không chọn invoice.
        let n_sel_reset = app.selected_worker_force.len();
        let reset_enabled = n_sel_reset > 0;
        ui.add_enabled_ui(reset_enabled, |ui| {
            let btn = egui::Button::new(RichText::new(format!("Reset ({})", n_sel_reset))
                    .size(11.5).color(Color32::WHITE).strong())
                .fill(if reset_enabled { Color32::from_rgb(200, 90, 90) }
                      else { Color32::from_rgb(120, 60, 60) })
                .min_size(egui::vec2(0.0_f32, BTN_H_W - 4.0_f32))
                .rounding(4.0_f32);
            let r = ui.add(btn);
            if !reset_enabled {
                r.clone().on_disabled_hover_text(
                    "Chọn invoice để reset (xóa cả backend + local + USER)");
            } else if r.on_hover_text(
                "Xóa các invoice đã chọn: backend DB + file storage + local WORKER + USER tool tự xóa qua WS"
            ).clicked() {
                app.action_worker_reset_selected();
            }
        });

        // Export master data cho ECUS5 — gom hàng NHẬP/XUẤT của TẤT CẢ invoice đang có,
        // khử trùng theo Mã SP, cho chọn loại nào → ra file loại đó.
        let export_menu = ui.menu_button(
            RichText::new("Export master").size(11.5).strong(),
            |ui| {
                ui.label(RichText::new("Xuất master cho ECUS5").size(11.0).weak());
                if ui.button("Hàng NHẬP").clicked() {
                    ui.close_menu();
                    app.action_worker_export_master("IMPORT");
                }
                if ui.button("Hàng XUẤT").clicked() {
                    ui.close_menu();
                    app.action_worker_export_master("EXPORT");
                }
            },
        );
        export_menu.response.on_hover_text(
            "Gom Mã SP/Tên/ĐVT/Mã HS từ HANG NHẬP/XUẤT của tất cả invoice → file master ECUS5");

        // Phase #12: Cấu hình folder export tờ khai của ECUS5 (In TK ghi ToKhaiHQ7N_/X_
        // ra đây). Per-máy — user tự chọn vì mỗi máy WORKER cài ECUS ở path khác nhau.
        let cur_dir = crate::config::tokhai_export_dir();
        let cfg_btn = ui.add(egui::Button::new(
                RichText::new("📁 Cấu hình file Tờ khai").size(11.5).strong())
            .min_size(egui::vec2(0.0_f32, BTN_H_W - 4.0_f32))
            .rounding(4.0_f32));
        if cfg_btn.on_hover_text(format!(
            "Chọn folder ECUS5 export tờ khai (In TK).\nĐang dùng: {}", cur_dir)).clicked()
        {
            if let Some(folder) = rfd::FileDialog::new()
                .set_title("Chọn folder export tờ khai của ECUS5 (vd C:\\ECUSDATA\\Tempts)")
                .pick_folder()
            {
                let path = folder.to_string_lossy().to_string();
                match crate::config::set_tokhai_export_dir(&path) {
                    Ok(_) => {
                        crate::models::ui_log(LogLevel::Info,
                            format!("✅ Đã đặt folder export tờ khai: {}", path));
                        // Phase #13: báo ngay backend để USER pre-check thấy đã cấu hình.
                        app.spawn_report_worker_config();
                    }
                    Err(e) => crate::models::ui_log(LogLevel::Warn,
                        format!("⚠ Lưu cấu hình folder tờ khai fail: {}", e)),
                }
            }
        }

        // HANDOFF v6 (Phase #1): Cấu hình folder ECUS5 export XML (menu Hệ thống → 17
        // → 2 CX → Export tờ khai... → file ECUS5VNACCS2018_ToKhai__STT<stt>.xml).
        // Per-máy — mỗi WORKER cài ECUS ở Desktop khác (`C:\Users\<user>\Desktop\ECUSDATA\TemplateXML`).
        // Màu badge vàng cam để phân biệt với "file Tờ khai" (green).
        let cur_xml_dir = crate::config::ecus_xml_export_dir();
        let xml_configured = crate::config::ecus_xml_export_dir_configured();
        let xml_btn_fill = if xml_configured {
            Color32::from_rgb(70, 110, 70)  // green when configured
        } else {
            Color32::from_rgb(160, 120, 40)  // amber when using fallback default
        };
        let xml_btn = ui.add(egui::Button::new(
                RichText::new("📁 Cấu hình file XML").size(11.5)
                    .color(Color32::WHITE).strong())
            .fill(xml_btn_fill)
            .min_size(egui::vec2(0.0_f32, BTN_H_W - 4.0_f32))
            .rounding(4.0_f32));
        let hover = if xml_configured {
            format!("Chọn folder ECUS5 export XML tờ khai.\nĐang dùng (đã cấu hình): {}",
                    cur_xml_dir)
        } else {
            format!("⚠ CHƯA cấu hình — đang dùng mặc định theo Desktop: {}\n\
                     Nếu path này không tồn tại, XML Export sẽ fail.\n\
                     Bấm để chọn folder TemplateXML của ECUS5.", cur_xml_dir)
        };
        if xml_btn.on_hover_text(hover).clicked() {
            // Start từ folder hiện tại (hoặc Desktop) để user dễ navigate
            let start_dir = std::path::PathBuf::from(&cur_xml_dir);
            let start_dir = if start_dir.is_dir() { start_dir }
                else { dirs::desktop_dir().unwrap_or_default() };
            if let Some(folder) = rfd::FileDialog::new()
                .set_title("Chọn folder TemplateXML (ECUS export XML tờ khai)")
                .set_directory(&start_dir)
                .pick_folder()
            {
                let path = folder.to_string_lossy().to_string();
                match crate::config::set_ecus_xml_export_dir(&path) {
                    Ok(_) => {
                        crate::models::ui_log(LogLevel::Info,
                            format!("✅ Đã đặt folder ECUS XML export: {}", path));
                    }
                    Err(e) => crate::models::ui_log(LogLevel::Warn,
                        format!("⚠ Lưu cấu hình folder XML fail: {}", e)),
                }
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Button::new(RichText::new("🚪 Đăng xuất").size(12.5))
                    .min_size(egui::vec2(100.0_f32, BTN_H_W))).clicked()
            {
                app.action_logout_public();
            }
            if let Some(auth) = &app.auth_clone_ref() {
                let name = auth.user.full_name.as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&auth.user.username);
                ui.label(RichText::new(format!("👤 {}", name))
                    .size(12.5).color(Color32::from_rgb(100, 180, 130)).strong());
            }
            ui.separator();
            // Theme
            use crate::app::ThemeMode;
            let override_mode = app.theme_override;
            let (sun_fill, moon_fill, sys_fill) = match override_mode {
                ThemeMode::Light => (Color32::from_rgb(230, 170, 60), Color32::TRANSPARENT, Color32::TRANSPARENT),
                ThemeMode::Dark => (Color32::TRANSPARENT, Color32::from_rgb(130, 130, 200), Color32::TRANSPARENT),
                ThemeMode::System => (Color32::TRANSPARENT, Color32::TRANSPARENT, Color32::from_rgb(100, 180, 130)),
            };
            let size = egui::vec2(32.0_f32, BTN_H_W);
            let ctx = ui.ctx().clone();
            if ui.add(egui::Button::new("☀").fill(sun_fill).min_size(size))
                .on_hover_text("Sáng").clicked() { app.set_theme_public(&ctx, ThemeMode::Light); }
            if ui.add(egui::Button::new("🌙").fill(moon_fill).min_size(size))
                .on_hover_text("Tối").clicked() { app.set_theme_public(&ctx, ThemeMode::Dark); }
            if ui.add(egui::Button::new("🖥").fill(sys_fill).min_size(size))
                .on_hover_text("Theo hệ thống").clicked() { app.set_theme_public(&ctx, ThemeMode::System); }
            ui.separator();
            // Filter + Search
            app.ui_filter_search(ui);
        });
    });
}

/// Patch 37.63.11: Status bar WORKER — stats đúng cho local DB
fn render_worker_status_bar(app: &mut ToKhaiApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        let total = app.rows_all_len();
        let (done, warning, error, pending) = app.rows_summary();
        ui.label(RichText::new(format!(
            "📊 Tổng {}   ✅ {}   ⚠ {}   ❌ {}   ⏳ {}",
            total, done, warning, error, pending
        )).size(12.5).color(Color32::from_rgb(160, 175, 200)));

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Button::new(RichText::new("ℹ About / Phím tắt").size(11.5))
                    .min_size(egui::vec2(130.0_f32, BTN_H_W - 4.0_f32))
                    .rounding(4.0))
                .on_hover_text("Thông tin + phím tắt").clicked()
            {
                app.open_about_public();
            }
        });
    });
}

/// Thẻ lớn hiển thị state scheduler + button.
fn render_scheduler_card(app: &mut ToKhaiApp, ui: &mut egui::Ui) {
    let state = app.scheduler_state;
    let is_dark = app.is_dark();

    let bg = if is_dark {
        Color32::from_rgb(35, 35, 45)
    } else {
        Color32::from_rgb(245, 245, 250)
    };

    egui::Frame::group(ui.style())
        .fill(bg)
        .rounding(8.0)
        .inner_margin(egui::Margin::symmetric(12.0, 8.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // Badge trạng thái
                egui::Frame::none()
                    .fill(state.badge_color())
                    .rounding(6.0)
                    .inner_margin(egui::Margin::symmetric(14.0, 6.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new(state.label_vi())
                            .color(Color32::WHITE).strong().size(16.0));
                    });
                ui.add_space(10.0);

                // Mô tả state
                match state {
                    WorkerScheduler::Idle => {
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Scheduler đang dừng.").size(14.0));
                            ui.label(RichText::new("Bấm ▶ Start để bắt đầu quét 30 phút/lần.")
                                .color(Color32::GRAY).size(12.5));
                        });
                    }
                    WorkerScheduler::Running => {
                        ui.vertical(|ui| {
                            ui.label(RichText::new("Đang xử lý batch — vui lòng chờ.").size(14.0));
                            ui.label(RichText::new("Khi xong, scheduler sẽ chờ tới mốc 30 phút tiếp theo.")
                                .color(Color32::GRAY).size(12.5));
                        });
                    }
                    WorkerScheduler::Sleeping { next_scan_at_unix } => {
                        let now = chrono::Utc::now().timestamp();
                        let remain = (next_scan_at_unix - now).max(0);
                        let mins = remain / 60;
                        let secs = remain % 60;
                        let utc_dt = chrono::DateTime::<chrono::Utc>::from_timestamp(
                            next_scan_at_unix, 0
                        ).unwrap_or_else(chrono::Utc::now);
                        let next_hhmm = utc_dt
                            .with_timezone(&chrono::Local)
                            .format("%H:%M")
                            .to_string();
                        ui.vertical(|ui| {
                            ui.label(RichText::new(format!(
                                "⏳ Scan tiếp theo lúc {} (còn {:02}:{:02})",
                                next_hhmm, mins, secs
                            )).size(14.0));
                            ui.label(RichText::new(
                                "Không có job nào đang chạy. Chờ đến giờ sẽ tự quét."
                            ).color(Color32::GRAY).size(12.5));
                        });
                    }
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // HANDOFF v5: WORKER KHÔNG còn nút "Tạo tờ khai". Việc tạo tờ khai (ECUS)
                    // do USER chủ động: USER chọn invoice đã xử lý xong data → bấm "Tạo tờ khai"
                    // → backend WS create_tokhai_request → WORKER sắp xếp theo loại + vào queue
                    // chạy ECUS tự động. WORKER chỉ còn: Trích xuất data (gửi AI) + Start/Dừng.
                    let working = !matches!(state, WorkerScheduler::Idle);

                    // ── ⚡ Trích xuất data (chỉ gửi AI, KHÔNG tạo tờ khai) ──
                    let n_sel = app.selected_worker_force.len();
                    ui.add_enabled_ui(!working && n_sel > 0, |ui| {
                        let btn = egui::Button::new(RichText::new(
                                format!("⚡ Trích xuất data ({})", n_sel)
                            ).size(15.0).color(Color32::WHITE).strong())
                            .fill(if !working && n_sel > 0 { Color32::from_rgb(220, 140, 60) }
                                  else { Color32::from_rgb(90, 90, 100) })
                            .rounding(6.0);
                        let r = ui.add(btn);
                        if working {
                            r.on_disabled_hover_text("Đang làm việc — bấm ⏸ Dừng trước khi thao tác");
                        } else if n_sel == 0 {
                            r.on_disabled_hover_text("Tick chọn invoice ở bảng bên dưới trước");
                        } else if r.on_hover_text(
                            "Gửi invoice đã chọn lên AI để trích xuất data (không tạo tờ khai)"
                        ).clicked() {
                            app.action_worker_force_process();
                        }
                    });
                    ui.add_space(4.0);

                    // ── Start / Dừng scheduler ──
                    if working {
                        if ui.add(egui::Button::new(
                                RichText::new("⏸ Dừng").size(15.0).color(Color32::WHITE).strong())
                                .fill(Color32::from_rgb(220, 90, 90))
                                .min_size(egui::vec2(120.0_f32, 32.0_f32))
                                .rounding(6.0_f32))
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Dừng scheduler. Job đang chạy sẽ chạy nốt rồi dừng.")
                            .clicked()
                        {
                            app.action_scheduler_stop();
                        }
                    } else if ui.add(egui::Button::new(
                                RichText::new("▶ Bắt đầu").size(15.0).color(Color32::WHITE).strong())
                                .fill(Color32::from_rgb(34, 139, 94))
                                .min_size(egui::vec2(120.0_f32, 32.0_f32))
                                .rounding(6.0_f32))
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Bật chế độ quét tự động — cấu hình delay")
                            .clicked()
                    {
                        app.selected_worker_force.clear();
                        app.action_scheduler_start();
                    }
                });
            });
        });
}

/// Bảng invoice của WORKER (xem được invoice của TẤT CẢ user).
/// Patch 37.63.1: thêm cột CHECKBOX ở đầu khi scheduler_state == Idle — để WORKER tick
/// chọn invoice bấm Force. Khi scheduler Running/Sleeping → cột checkbox disabled (xám).
fn render_worker_table(app: &mut ToKhaiApp, ui: &mut egui::Ui) {
    // Patch 37.63.34: tăng row height +4px để badge không bị cắt bottom.
    let text_h = egui::TextStyle::Body.resolve(ui.style()).size + 14.0;
    let filtered: Vec<InvoiceRow> = app.filtered_rows_cloned();
    let is_dark = app.is_dark();
    let scheduler_idle = app.scheduler_state == WorkerScheduler::Idle;

    // Patch 37.63.35: khi KHÔNG có hồ sơ → render empty state chiếm TOÀN BỘ
    // vùng còn lại của CentralPanel (bg + text center), thay vì 1 dòng nhỏ ở góc.
    if filtered.is_empty() {
        render_worker_empty_state(ui, is_dark);
        return;
    }

    // Patch 37.63.11: BỎ summary line "Tổng: ... Done: ..." (đã có ở footer status bar)
    // Chỉ hiện hint khi scheduler đang chạy
    if !scheduler_idle {
        ui.horizontal(|ui| {
            ui.label(RichText::new("🔒 Scheduler đang chạy — chọn invoice bị tắt")
                .color(Color32::from_rgb(220, 160, 70)).size(12.0).italics());
        });
        ui.add_space(2.0_f32);
    }

    // Checkbox header state (tri-state)
    let eligible_ids: Vec<i64> = filtered.iter()
        .filter(|r| r.status.is_selectable() || matches!(r.status,
            InvoiceStatus::Done | InvoiceStatus::Error | InvoiceStatus::Ready))
        .map(|r| r.id).collect();
    let all_selected = !eligible_ids.is_empty()
        && eligible_ids.iter().all(|id| app.selected_worker_force.contains(id));

    // Patch 37.63.6: table không resize, full width (cột cuối remainder fill)
    TableBuilder::new(ui)
        .striped(true)
        .resizable(false)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::exact(44.0_f32))                      // Checkbox
        .column(Column::exact(110.0_f32))                     // Dạng
        .column(Column::exact(150.0_f32))                     // Số Invoice
        .column(Column::initial(460.0_f32).at_least(280.0_f32)) // Folder (Patch 37.63.33: wider)
        .column(Column::exact(220.0_f32))                     // Trạng thái
        .column(Column::remainder().at_least(160.0_f32))      // Chi tiết fill
        .header(32.0, |mut header| {
            // Header checkbox: chọn/bỏ chọn all khi Idle, disabled khi scheduler chạy
            header.col(|ui| {
                ui.add_enabled_ui(scheduler_idle, |ui| {
                    let mut on = all_selected;
                    if ui.checkbox(&mut on, "")
                        .on_hover_text(if scheduler_idle {
                            "Chọn/bỏ chọn tất cả invoice hiển thị"
                        } else {
                            "Scheduler đang chạy — không chọn được"
                        })
                        .changed()
                    {
                        if on { app.selected_worker_force.extend(eligible_ids.iter().copied()); }
                        else { for id in &eligible_ids { app.selected_worker_force.remove(id); } }
                    }
                });
            });
            header.col(|ui| { ui.strong("Dạng"); });
            header.col(|ui| { ui.strong("Số Invoice"); });
            header.col(|ui| { ui.strong("Folder"); });
            header.col(|ui| { ui.strong("Trạng thái"); });
            header.col(|ui| { ui.strong("Chi tiết / Tiến độ"); });
        })
        .body(|mut body| {
            for row in &filtered {
                body.row(text_h, |mut tr| {
                    // Checkbox cell: enabled khi Idle + status selectable (hoặc Done/Error/Ready để retry)
                    tr.col(|ui| {
                        let can_select = scheduler_idle && (row.status.is_selectable()
                            || matches!(row.status,
                                InvoiceStatus::Done | InvoiceStatus::Error | InvoiceStatus::Ready));
                        ui.add_enabled_ui(can_select, |ui| {
                            let mut on = app.selected_worker_force.contains(&row.id);
                            if ui.checkbox(&mut on, "").changed() {
                                if on { app.selected_worker_force.insert(row.id); }
                                else { app.selected_worker_force.remove(&row.id); }
                            }
                        });
                    });
                    tr.col(|ui| {
                        let (icon, text, color) = match row.flow {
                            FlowType::Import => ("📥", "Nhập khẩu", Color32::from_rgb(100, 140, 210)),
                            FlowType::Export => ("📤", "Xuất khẩu", Color32::from_rgb(70, 180, 110)),
                        };
                        ui.label(RichText::new(format!("{} {}", icon, text))
                            .color(color).size(12.0).strong());
                    });
                    tr.col(|ui| {
                        // Patch 37.63.34: compact badge — nhỏ gọn vừa row height.
                        if row.has_ai_data {
                            let btn = egui::Button::new(
                                RichText::new(format!("👁 #{}", row.invoice_no))
                                    .color(Color32::from_rgb(140, 200, 240))
                                    .size(11.5).strong())
                                .fill(Color32::from_rgb(28, 58, 86))
                                .stroke(egui::Stroke::new(1.0_f32,
                                    Color32::from_rgb(50, 110, 160)))
                                .min_size(egui::vec2(0.0_f32, 22.0_f32))
                                .rounding(4.0_f32);
                            if ui.add(btn).clicked() {
                                app.open_view_data(row.id, &row.invoice_no);
                            }
                        } else {
                            ui.add(egui::Label::new(
                                RichText::new(&row.invoice_no).monospace().size(12.0)));
                        }
                    });
                    tr.col(|ui| { ui.label(&row.folder_name).on_hover_text(&row.pdf_path); });
                    // Patch 37.63.41: dùng chung badge style với USER (Tailwind palette).
                    tr.col(|ui| { render_status_cell_worker(ui, row, is_dark); });
                    tr.col(|ui| {
                        if let Some(w) = &row.cross_warning {
                            ui.label(RichText::new(format!("🚨 {}", w))
                                .color(Color32::from_rgb(230, 80, 80)).small());
                        } else if let Some(err) = &row.error_message {
                            ui.label(RichText::new(format!("⚠ {}", err))
                                .color(Color32::from_rgb(230, 100, 100)).small());
                        } else if let Some(step) = &row.current_step {
                            ui.horizontal(|ui| {
                                if let Some(pct) = row.progress_pct {
                                    ui.add(egui::ProgressBar::new(pct / 100.0)
                                        .desired_width(80.0)
                                        .text(format!("{:.0}%", pct)));
                                }
                                ui.label(RichText::new(step).small().color(Color32::GRAY));
                            });
                        } else if let Some(done) = &row.done_at {
                            ui.label(RichText::new(format!("✓ {}", done))
                                .color(Color32::from_rgb(90, 180, 110)).small());
                        }
                    });
                });
            }
            // Patch 37.63.35: empty state đã handle trước khi dựng table (return sớm).
        });
}

/// Patch 37.63.35: empty state WORKER — full-width placeholder với bg + icon + 2 dòng.
fn render_worker_empty_state(ui: &mut egui::Ui, is_dark: bool) {
    let avail = ui.available_size();
    let bg = if is_dark {
        Color32::from_rgb(22, 30, 42)
    } else {
        Color32::from_rgb(241, 245, 249)
    };
    let border = if is_dark {
        Color32::from_rgb(45, 55, 75)
    } else {
        Color32::from_rgb(203, 213, 225)
    };
    let fg_title = if is_dark {
        Color32::from_rgb(180, 190, 210)
    } else {
        Color32::from_rgb(71, 85, 105)
    };
    let fg_sub = if is_dark {
        Color32::from_rgb(130, 140, 160)
    } else {
        Color32::from_rgb(100, 116, 139)
    };

    egui::Frame::none()
        .fill(bg)
        .stroke(egui::Stroke::new(1.0_f32, border))
        .rounding(10.0_f32)
        .inner_margin(egui::Margin::symmetric(24.0_f32, 32.0_f32))
        .show(ui, |ui| {
            ui.set_min_size(avail);
            ui.vertical_centered(|ui| {
                ui.add_space((avail.y / 2.0 - 70.0).max(20.0));
                ui.label(RichText::new("📥").size(48.0));
                ui.add_space(12.0);
                ui.label(
                    RichText::new("Chưa có hồ sơ nào trong hệ thống")
                        .size(16.0).strong().color(fg_title)
                );
                ui.add_space(6.0);
                ui.label(
                    RichText::new("Hồ sơ sẽ hiện ở đây khi USER upload lên server.")
                        .size(13.0).color(fg_sub).italics()
                );
            });
        });
}

// Patch 37.63.41: Status cell cho WORKER — copy từ app_user.rs::render_status_cell
// (Tailwind palette) để UI WORKER & USER đồng nhất badge style.
fn render_status_cell_worker(ui: &mut egui::Ui, row: &InvoiceRow, is_dark: bool) {
    // Warning: số vận đơn/invoice/TBHĐ không khớp
    if row.cross_warning.is_some() || row.status == InvoiceStatus::Warning {
        let msg = row.cross_warning.as_deref().unwrap_or("Số vận đơn không khớp");
        egui::Frame::none()
            .fill(Color32::from_rgb(120, 53, 15))         // amber-900
            .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(217, 119, 6)))
            .rounding(4.0_f32)
            .inner_margin(egui::Margin::symmetric(10.0_f32, 4.0_f32))
            .show(ui, |ui| {
                ui.label(RichText::new("⚠ CẢNH BÁO — skip ECUS")
                    .color(Color32::from_rgb(254, 215, 170)).strong().size(11.5));
            });
        ui.label(RichText::new(msg).color(Color32::from_rgb(220, 160, 70)).small());
        return;
    }
    if row.status == InvoiceStatus::Done {
        let (bg, fg, border) = (
            Color32::from_rgb(16, 94, 60),
            Color32::from_rgb(220, 252, 231),
            Color32::from_rgb(34, 139, 94),
        );
        let label = if let Some(stt) = &row.so_to_khai {
            format!("📋 Tờ khai #{}", stt)
        } else {
            "✅ Đã tạo tờ khai".to_string()
        };
        egui::Frame::none()
            .fill(bg).stroke(egui::Stroke::new(1.0_f32, border))
            .rounding(4.0_f32).inner_margin(egui::Margin::symmetric(10.0_f32, 4.0_f32))
            .show(ui, |ui| { ui.label(RichText::new(label).color(fg).strong().size(11.5)); });
        return;
    }
    if row.status == InvoiceStatus::Error {
        egui::Frame::none()
            .fill(Color32::from_rgb(127, 29, 29))
            .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(220, 38, 38)))
            .rounding(4.0_f32).inner_margin(egui::Margin::symmetric(10.0_f32, 4.0_f32))
            .show(ui, |ui| {
                ui.label(RichText::new("❌ Lỗi tạo tờ khai")
                    .color(Color32::from_rgb(254, 226, 226)).strong().size(11.5));
            });
        return;
    }
    let (bg, fg, border) = match row.status {
        InvoiceStatus::Uploaded => (
            Color32::from_rgb(55, 65, 81),
            Color32::from_rgb(209, 213, 219),
            Color32::from_rgb(75, 85, 99),
        ),
        InvoiceStatus::Queued | InvoiceStatus::AiProcessing
        | InvoiceStatus::AiDoneWaitOcr | InvoiceStatus::OcrDoneWaitAi => (
            Color32::from_rgb(120, 53, 15),
            Color32::from_rgb(254, 215, 170),
            Color32::from_rgb(217, 119, 6),
        ),
        InvoiceStatus::Ready => (
            Color32::from_rgb(22, 78, 99),
            Color32::from_rgb(207, 250, 254),
            Color32::from_rgb(8, 145, 178),
        ),
        InvoiceStatus::EcusProcessing => (
            Color32::from_rgb(30, 58, 138),
            Color32::from_rgb(219, 234, 254),
            Color32::from_rgb(59, 130, 246),
        ),
        _ => (
            Color32::from_rgb(55, 65, 81),
            Color32::from_rgb(209, 213, 219),
            Color32::from_rgb(75, 85, 99),
        ),
    };
    egui::Frame::none()
        .fill(bg).stroke(egui::Stroke::new(1.0_f32, border))
        .rounding(4.0_f32).inner_margin(egui::Margin::symmetric(10.0_f32, 4.0_f32))
        .show(ui, |ui| {
            ui.label(RichText::new(row.status.label_vi()).color(fg).strong().size(11.5));
        });
    let _ = is_dark;
}
