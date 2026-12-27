//! Patch 37.63: Layout dành riêng cho role USER.
//!
//! USER có quyền hạn hẹp:
//!  - Upload folder (drag-drop hoặc nút "+ Hồ sơ") theo đúng loại Nhập/Xuất
//!  - Xem danh sách invoice CỦA MÌNH (filter theo flow + status + search)
//!  - Bấm "🔍 Đối chiếu" để mở layout đối chiếu (bên trái tờ khai .xlsx,
//!    bên phải chứng từ gốc) — phase sau khi extract tọa độ xong.
//!
//! USER KHÔNG có:
//!  - Checkbox chọn (cột AI, cột Tờ khai)
//!  - Nút "Xử lý đã chọn", "Tự động tạo tờ khai", "Xoá", "Reset kẹt"
//!
//! WORKER role mới là người xử lý thật.
//!
//! Module này KHÔNG đụng vào state của `ToKhaiApp` ngoài field public cần đọc.
//! Toàn bộ dispatch nằm trong `app.rs::update()`.

use crate::app::{AiDataState, EcusBatchResult, ToKhaiApp};
use crate::models::*;
use egui::{Color32, RichText};
use egui_extras::{Column, TableBuilder};

// Patch 37.63.11: Side padding chuẩn + border cho các widget.
const SIDE_PAD: f32 = 20.0;
const BTN_HEIGHT: f32 = 30.0;  // Button chuẩn cao 30px cho hài hòa

fn padded_frame(ctx: &egui::Context) -> egui::Frame {
    egui::Frame::default()
        .inner_margin(egui::Margin::symmetric(SIDE_PAD, 8.0_f32))
        .fill(ctx.style().visuals.panel_fill)
}

/// Patch 37.63.11: set style cho widget uniform height + border rõ hơn.
fn apply_uniform_style(ui: &mut egui::Ui) {
    let visuals = ui.visuals_mut();
    // Border mềm cho input + button inactive
    let border = if visuals.dark_mode {
        Color32::from_rgb(60, 70, 85)
    } else {
        Color32::from_rgb(200, 206, 215)
    };
    visuals.widgets.inactive.bg_stroke = egui::Stroke::new(1.0_f32, border);
    visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.5_f32, Color32::from_rgb(130, 170, 230));
    visuals.widgets.active.bg_stroke = egui::Stroke::new(1.5_f32, Color32::from_rgb(90, 160, 230));
    // Uniform widget height
    ui.spacing_mut().interact_size.y = BTN_HEIGHT;
    ui.spacing_mut().button_padding = egui::vec2(10.0_f32, 6.0_f32);
}

/// Render toàn bộ main window cho role USER.
pub fn render(app: &mut ToKhaiApp, ctx: &egui::Context) {
    // HANDOFF v5 (fix 2 toast): KHÔNG gọi handle_dropped_files ở đây nữa — đã được gọi
    // 1 lần trong ToKhaiApp::update() (app.rs) cho mọi role. Gọi lại ở đây khiến 1 lần
    // thả file bị xử lý 2 lần → 2 toast.

    // Patch 37.63.11: BỎ header "🛃 Tool nhập..." + "Thêm folder" + summary.
    // Chỉ 1 top panel compact gộp mọi thứ: Xóa + Filter + Search + Bell + Theme + User + Logout
    egui::TopBottomPanel::top("user_topbar")
        .frame(padded_frame(ctx))
        .exact_height(50.0_f32)
        .show(ctx, |ui| {
            apply_uniform_style(ui);
            render_user_toolbar(app, ui);
        });

    // Patch 37.63.35: BỎ bottom status bar USER
    // ("📊 Tổng / ✅ / ⚠ / ❌ / ⏳") — rối, user ko quan tâm số tổng.

    egui::TopBottomPanel::bottom("user_log")
        .frame(padded_frame(ctx))
        .resizable(true)
        .default_height(150.0_f32).min_height(90.0_f32)
        .show(ctx, |ui| {
            apply_uniform_style(ui);
            app.ui_log(ui);
        });

    egui::CentralPanel::default()
        .frame(egui::Frame::default()
            .inner_margin(egui::Margin::symmetric(SIDE_PAD, 10.0_f32))
            .fill(ctx.style().visuals.panel_fill))
        .show(ctx, |ui| {
            apply_uniform_style(ui);
            render_user_table(app, ui);
        });

    // Reuse dialogs (upload / scan confirm / flow choice / Đối chiếu modal)
    app.ui_flow_choice_popup(ctx);
    app.ui_scan_confirm(ctx);
    app.ui_overwrite_confirm(ctx);
    app.ui_toast(ctx);
    app.ui_view_data(ctx);
    render_reconcile_modal(app, ctx);
    render_notification_popup(app, ctx);
    // Patch 37.63.42: Popup "🏁 Hoàn tất tạo tờ khai" khi WORKER done batch
    render_ecus_batch_result_popup(app, ctx);
    // Patch 37.63.6: Popup confirm xóa invoice
    render_delete_confirm_popup(app, ctx);
    // Patch 37.63.15: Popup lớn khi xóa bị chặn vì invoice đang xử lý
    render_processing_blocked_popup(app, ctx);
    // Patch 37.63.19: Dialog JSON AI data (click folder badge)
    render_ai_data_dialog(app, ctx);
    // HANDOFF v5 (M1): Modal Quản lý Master Data (nút 🗂)
    crate::master_modal::render(app, ctx);
}

/// Patch 37.63.19: Modal hiển thị JSON AI data đã trích xuất cho 1 invoice.
/// Fetch ngầm qua thread (open_ai_data_dialog), kết quả vào state sau 1-2s.
fn render_ai_data_dialog(app: &mut ToKhaiApp, ctx: &egui::Context) {
    let Some(dlg) = app.ai_data_dialog.clone() else { return; };
    let mut dismiss = false;
    let mut copy_json: Option<String> = None;
    egui::Window::new(format!("📋 Dữ liệu AI — {}", dlg.folder_name))
        .collapsible(false).resizable(true)
        .default_width(760.0_f32).default_height(560.0_f32)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0_f32, 0.0_f32))
        .show(ctx, |ui| {
            ui.add_space(6.0_f32);
            ui.horizontal(|ui| {
                ui.label(RichText::new("Số invoice:").size(12.5));
                ui.label(RichText::new(&dlg.invoice_no).monospace().strong().size(13.0));
                let avail = ui.available_width();
                ui.add_space((avail - 160.0_f32).max(0.0));
                if ui.add(egui::Button::new(RichText::new("✕ Đóng").size(12.5))
                        .rounding(4.0_f32)).clicked() { dismiss = true; }
            });
            ui.separator();
            match &dlg.state {
                AiDataState::Loading => {
                    ui.vertical_centered(|ui| {
                        ui.add_space(80.0_f32);
                        ui.spinner();
                        ui.add_space(8.0_f32);
                        ui.label(RichText::new("Đang tải dữ liệu từ server...").weak());
                    });
                }
                AiDataState::Failed(e) => {
                    ui.add_space(20.0_f32);
                    ui.label(RichText::new(format!("❌ Lỗi: {}", e))
                        .color(Color32::from_rgb(220, 90, 90)));
                }
                AiDataState::Loaded(v) => {
                    let pretty = serde_json::to_string_pretty(v)
                        .unwrap_or_else(|_| "<không parse được>".to_string());
                    ui.horizontal(|ui| {
                        if ui.add(egui::Button::new(RichText::new("📋 Copy JSON").size(12.5))
                                .rounding(4.0_f32)).clicked() {
                            copy_json = Some(pretty.clone());
                        }
                        ui.label(RichText::new(format!("{} ký tự", pretty.len())).weak().size(12.0));
                    });
                    ui.add_space(4.0_f32);
                    egui::ScrollArea::both()
                        .max_height(420.0_f32).auto_shrink([false; 2])
                        .show(ui, |ui| {
                            ui.add(egui::TextEdit::multiline(&mut pretty.as_str())
                                .code_editor()
                                .desired_width(f32::INFINITY)
                                .desired_rows(24));
                        });
                }
            }
            ui.add_space(4.0_f32);
        });
    if let Some(s) = copy_json {
        ctx.copy_text(s);
        app.flash("Đã copy JSON vào clipboard", Color32::from_rgb(90, 180, 110));
    }
    if dismiss {
        app.ai_data_dialog = None;
        app.ai_data_rx = None;
    }
}

/// Patch 37.63.15: Popup lớn (modal center) hiện khi delete bị backend chặn vì invoice
/// đang trong trạng thái processing (queued / ai_processing / ecus_processing).
/// Liệt kê các invoice_no bị chặn, user bấm "Đã hiểu" để đóng + thử lại sau khi xong.
fn render_processing_blocked_popup(app: &mut ToKhaiApp, ctx: &egui::Context) {
    let Some(nos) = app.processing_blocked_popup.clone() else { return; };
    if nos.is_empty() {
        app.processing_blocked_popup = None;
        return;
    }
    let mut dismiss = false;
    egui::Window::new("⚠ Không thể xóa invoice đang xử lý")
        .collapsible(false).resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0_f32, 0.0_f32))
        .default_width(520.0_f32)
        .show(ctx, |ui| {
            ui.add_space(6.0_f32);
            ui.label(RichText::new(format!(
                "Có {} invoice đang được WORKER xử lý — không thể xóa lúc này:",
                nos.len()
            )).size(14.0).strong().color(Color32::from_rgb(220, 150, 60)));
            ui.add_space(8.0_f32);
            egui::ScrollArea::vertical().max_height(260.0_f32).show(ui, |ui| {
                for no in &nos {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("•").color(Color32::from_rgb(220, 150, 60)));
                        ui.label(RichText::new(no).monospace().size(13.0));
                    });
                }
            });
            ui.add_space(10.0_f32);
            ui.label(RichText::new(
                "Hãy chờ WORKER xử lý xong (trạng thái chuyển thành ✅ Done hoặc ❌ Error) \
                 rồi thử xóa lại."
            ).color(Color32::from_rgb(140, 140, 150)).size(12.5));
            ui.add_space(14.0_f32);
            ui.horizontal(|ui| {
                ui.add_space(ui.available_width() - 120.0_f32);
                if ui.add(egui::Button::new(RichText::new("✓ Đã hiểu").size(13.5)
                        .color(Color32::WHITE).strong())
                    .fill(Color32::from_rgb(90, 120, 200)).rounding(4.0_f32))
                    .clicked() { dismiss = true; }
            });
            ui.add_space(4.0_f32);
        });
    if dismiss { app.processing_blocked_popup = None; }
}

/// Patch 37.63: Popup hiển thị notifications chưa đọc khi user mở app / login.
fn render_notification_popup(app: &mut ToKhaiApp, ctx: &egui::Context) {
    if !app.notification_popup_open { return; }
    // Patch 37.63.57 (Phase #13): cho phép mở popup kể cả khi list rỗng
    // (user click 🔔 toolbar → thấy "Không có thông báo").
    let items: Vec<_> = app.pending_notifications.clone().unwrap_or_default();
    let is_empty = items.is_empty();

    let mut dismiss = false;
    let mut close_only = false;
    egui::Window::new("🔔 Thông báo")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .default_width(560.0)
        .show(ctx, |ui| {
            if is_empty {
                ui.add_space(20.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("🔕").size(48.0).color(Color32::GRAY));
                    ui.add_space(8.0);
                    ui.label(RichText::new("Không có thông báo nào")
                        .size(16.0).color(Color32::GRAY));
                });
                ui.add_space(20.0);
                ui.separator();
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.add(egui::Button::new(RichText::new("✕ Đóng").size(14.0)
                                .color(Color32::WHITE).strong())
                                .fill(Color32::from_rgb(90, 100, 120))
                                .rounding(6.0))
                            .clicked()
                        {
                            close_only = true;
                        }
                    });
                });
                return;
            }

            ui.heading(format!("Bạn có {} thông báo", items.len()));
            ui.separator();
            // Patch 37.63.57 (Phase #13): max_height 420 (was 360) — hiển thị
            // thêm 1-2 noti trước khi phải scroll.
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                for (i, n) in items.iter().enumerate() {
                    if i > 0 { ui.separator(); }
                    ui.horizontal(|ui| {
                        let (icon, color) = match n.notif_type.as_str() {
                            "batch_done" => ("✅", Color32::from_rgb(90, 180, 110)),
                            "batch_warning" => ("⚠", Color32::from_rgb(230, 170, 50)),
                            "batch_error" => ("❌", Color32::from_rgb(220, 90, 90)),
                            "ecus_done" => ("📋", Color32::from_rgb(90, 160, 230)),
                            _ => ("🔔", Color32::GRAY),
                        };
                        ui.label(RichText::new(icon).size(20.0).color(color));
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&n.title).strong().size(14.0));
                            if let Some(body) = &n.body {
                                ui.label(RichText::new(body).color(Color32::GRAY).size(12.5));
                            }
                            if let Some(ts) = &n.created_at {
                                // Patch 37.63.43: format ISO8601 UTC → "hh:mm:ss dd/MM/yyyy" (VN).
                                let formatted = format_iso_to_vn(ts);
                                ui.label(RichText::new(formatted)
                                    .color(Color32::GRAY).italics().size(11.0));
                            }
                        });
                    });
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("OK — Đánh dấu đã đọc").size(14.0)
                            .color(Color32::WHITE).strong())
                            .fill(Color32::from_rgb(70, 160, 230))
                            .rounding(6.0))
                        .clicked()
                    {
                        dismiss = true;
                    }
                    ui.add_space(8.0);
                    if ui.add(egui::Button::new(RichText::new("✕ Đóng").size(13.0)
                            .color(Color32::WHITE))
                            .fill(Color32::from_rgb(90, 100, 120))
                            .rounding(6.0))
                        .clicked()
                    {
                        close_only = true;
                    }
                });
            });
        });

    if dismiss {
        app.dismiss_notification_popup();
    } else if close_only {
        // Đóng popup nhưng giữ nguyên list (user có thể mở lại qua nút 🔔).
        app.notification_popup_open = false;
    }
}

fn render_user_toolbar(app: &mut ToKhaiApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        // ── LEFT: Xóa + Bell ──
        let n_del = app.selected_user_delete.len();
        let can_del = n_del > 0;
        ui.add_enabled_ui(can_del, |ui| {
            let btn = egui::Button::new(RichText::new(format!("🗑 Xóa ({})", n_del))
                    .size(13.0).color(Color32::WHITE).strong())
                .fill(if can_del { Color32::from_rgb(220, 90, 90) }
                      else { Color32::from_rgb(100, 100, 110) })
                .rounding(4.0)
                .min_size(egui::vec2(100.0_f32, BTN_HEIGHT));
            let r = ui.add(btn);
            if !can_del {
                r.clone().on_disabled_hover_text("Tick chọn invoice trước");
            } else if r.on_hover_text("Xóa invoice đã chọn (có confirm)").clicked() {
                app.action_user_delete_prompt();
            }
        });

        // ── HANDOFF v5 (M1): nút 🗂 Master Data ──
        if ui.add(egui::Button::new(RichText::new("🗂 Master").size(13.0)
                    .color(Color32::WHITE).strong())
                .fill(Color32::from_rgb(120, 95, 200))
                .rounding(4.0)
                .min_size(egui::vec2(96.0_f32, BTN_HEIGHT)))
            .on_hover_text("Quản lý Master Data (nạp HS code / mô tả hàng hóa)")
            .clicked()
        {
            app.master_modal.open = true;
        }

        // ── HANDOFF v5 (M4): Tạo tờ khai + Ngưng ──
        // Chỉ tính invoice ĐÃ xử lý xong data (Ready). Cho phép thêm KỂ CẢ khi worker đang
        // chạy (worker nhận thêm → đưa vào queue, sort theo loại đang chạy).
        let frows = app.filtered_rows_cloned();
        let sel_rows: Vec<&InvoiceRow> = frows.iter()
            .filter(|r| app.selected_user_delete.contains(&r.id)).collect();
        let n_sel = sel_rows.len();
        let n_ready_sel = sel_rows.iter().filter(|r| r.status == InvoiceStatus::Ready).count();
        // HANDOFF v5: nếu CHỌN TRÚNG invoice CHƯA xử lý xong (không phải Ready) → disable.
        // Chỉ bật khi có chọn VÀ TẤT CẢ đều Ready.
        let all_ready = n_sel > 0 && n_ready_sel == n_sel;
        let job_active = app.user_job_active
            || frows.iter().any(|r| r.status == InvoiceStatus::EcusProcessing);
        ui.add_enabled_ui(all_ready, |ui| {
            let r = ui.add(egui::Button::new(
                    RichText::new(format!("✅ Tạo tờ khai ({})", n_sel))
                        .size(13.0).color(Color32::WHITE).strong())
                .fill(if all_ready { Color32::from_rgb(60, 170, 90) }
                      else { Color32::from_rgb(100, 100, 110) })
                .rounding(4.0)
                .min_size(egui::vec2(140.0_f32, BTN_HEIGHT)));
            if n_sel == 0 {
                r.on_disabled_hover_text("Tick chọn invoice đã xử lý xong data (Chờ tạo tờ khai)");
            } else if !all_ready {
                r.on_disabled_hover_text(
                    "Có invoice CHƯA xử lý xong data trong lựa chọn — bỏ chọn chúng rồi thử lại");
            } else if r.on_hover_text(
                "Gửi invoice đã xử lý xong cho worker (có thể thêm khi đang chạy)").clicked() {
                app.action_user_create_tokhai();
            }
        });
        if job_active {
            if ui.add(egui::Button::new(RichText::new("⏹ Ngưng").size(13.0)
                        .color(Color32::WHITE).strong())
                    .fill(Color32::from_rgb(220, 120, 60))
                    .rounding(4.0)
                    .min_size(egui::vec2(92.0_f32, BTN_HEIGHT)))
                .on_hover_text("Ngưng JOB đang chạy → rollback các tờ về 'chờ làm'")
                .clicked()
            {
                app.action_user_stop_tokhai();
            }
        }

        // Patch 37.63.35: BỎ icon chuông 🔔. Notification popup vẫn tự mở sau login
        // nếu có items, nhưng không có nút toolbar nữa (user feedback: thừa).

        // ── RIGHT (reverse): Logout + User + Theme + Search + Filter ──
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add(egui::Button::new(RichText::new("🚪 Đăng xuất").size(12.5))
                    .min_size(egui::vec2(100.0_f32, BTN_HEIGHT))).clicked()
            {
                app.action_logout_public();
            }
            // User name
            if let Some(auth) = &app.auth_clone_ref() {
                let name = auth.user.full_name.as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&auth.user.username);
                ui.label(RichText::new(format!("👤 {}", name))
                    .size(12.5).color(Color32::from_rgb(100, 180, 130)).strong());
            }
            ui.separator();
            // Theme toggles
            render_theme_toggles(app, ui);
            ui.separator();
            // Filter + Search
            app.ui_filter_search(ui);
            // Patch 37.63.57 (Phase #13): nút 🔔 noti bên TRÁI nút Filter (trong
            // right_to_left layout, cái sau nằm trái cái trước). Badge số noti chưa
            // đọc. Click → mở popup noti thủ công.
            ui.separator();
            let n_notif = app.pending_notifications_count();
            let (bell_label, bell_fill) = if n_notif > 0 {
                (format!("🔔 {}", n_notif),
                 Color32::from_rgb(230, 140, 60))
            } else {
                ("🔔".to_string(),
                 Color32::from_rgb(70, 80, 100))
            };
            let bell_btn = egui::Button::new(RichText::new(bell_label)
                    .size(12.5).color(Color32::WHITE).strong())
                .fill(bell_fill)
                .min_size(egui::vec2(if n_notif > 0 { 60.0 } else { 44.0 }, BTN_HEIGHT))
                .rounding(4.0);
            if ui.add(bell_btn)
                .on_hover_text(if n_notif > 0 {
                    format!("Xem {} thông báo", n_notif)
                } else {
                    "Xem thông báo (trống)".to_string()
                })
                .clicked()
            {
                app.open_notification_popup();
            }
        });
    });
}

/// Patch 37.63.11: 3 nút theme nhỏ
fn render_theme_toggles(app: &mut ToKhaiApp, ui: &mut egui::Ui) {
    use crate::app::ThemeMode;
    let override_mode = app.theme_override;
    let (sun_fill, moon_fill, sys_fill) = match override_mode {
        ThemeMode::Light => (Color32::from_rgb(230, 170, 60), Color32::TRANSPARENT, Color32::TRANSPARENT),
        ThemeMode::Dark => (Color32::TRANSPARENT, Color32::from_rgb(130, 130, 200), Color32::TRANSPARENT),
        ThemeMode::System => (Color32::TRANSPARENT, Color32::TRANSPARENT, Color32::from_rgb(100, 180, 130)),
    };
    let size = egui::vec2(32.0_f32, BTN_HEIGHT);
    let ctx = ui.ctx().clone();
    if ui.add(egui::Button::new("☀").fill(sun_fill).min_size(size))
        .on_hover_text("Sáng").clicked() { app.set_theme_public(&ctx, ThemeMode::Light); }
    if ui.add(egui::Button::new("🌙").fill(moon_fill).min_size(size))
        .on_hover_text("Tối").clicked() { app.set_theme_public(&ctx, ThemeMode::Dark); }
    if ui.add(egui::Button::new("🖥").fill(sys_fill).min_size(size))
        .on_hover_text("Theo hệ thống").clicked() { app.set_theme_public(&ctx, ThemeMode::System); }
}

// Patch 37.63.35: BỎ render_user_status_bar — status bar đã bị gỡ khỏi UI.

/// Table KHÔNG CÓ 2 cột checkbox, KHÔNG CÓ nút xử lý.
/// Thêm cột cuối "Đối chiếu" — mỗi row có nút 🔍.
fn render_user_table(app: &mut ToKhaiApp, ui: &mut egui::Ui) {
    // Patch 37.63.34: tăng row height +4px để badge folder/tờ khai không bị cắt bottom.
    let text_h = egui::TextStyle::Body.resolve(ui.style()).size + 14.0;
    let filtered: Vec<InvoiceRow> = app.filtered_rows_cloned();
    let is_dark = app.is_dark();

    // Patch 37.63.11: Empty state FULLSCREEN centered — thay vì 1 row trong table
    if filtered.is_empty() && app.rows_all_len() == 0 {
        let avail = ui.available_size();
        ui.allocate_ui_with_layout(
            avail,
            egui::Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0_f32);
                    ui.label(RichText::new("📥")
                        .size(72.0).color(Color32::from_rgb(130, 170, 230)));
                    ui.add_space(16.0_f32);
                    ui.label(RichText::new("Chưa có hồ sơ nào")
                        .size(20.0).strong().color(Color32::from_rgb(180, 190, 210)));
                    ui.add_space(8.0_f32);
                    ui.label(RichText::new("Kéo thả folder vào cửa sổ để upload")
                        .size(14.0).color(Color32::GRAY).italics());
                });
            }
        );
        return;
    }

    // Patch 37.63.6: Table không resize, full width, có cột checkbox trước "Dạng".
    // Tri-state header checkbox: all / partial / none.
    let all_ids: Vec<i64> = filtered.iter().map(|r| r.id).collect();
    let all_selected = !all_ids.is_empty()
        && all_ids.iter().all(|id| app.selected_user_delete.contains(id));
    let shift_held = ui.input(|i| i.modifiers.shift);

    TableBuilder::new(ui)
        .striped(true)
        .resizable(false)                                   // Patch 37.63.6: không resize
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::exact(44.0_f32))                    // Checkbox
        .column(Column::exact(110.0_f32))                   // Dạng
        .column(Column::initial(380.0_f32).at_least(220.0_f32)) // Folder
        .column(Column::exact(220.0_f32))                   // Trạng thái
        .column(Column::remainder().at_least(160.0_f32))    // Chi tiết (flex-fill)
        .column(Column::exact(130.0_f32))                   // Đối chiếu
        .header(32.0_f32, |mut header| {
            header.col(|ui| {
                let mut on = all_selected;
                if ui.checkbox(&mut on, "")
                    .on_hover_text("Chọn/bỏ chọn tất cả invoice hiển thị")
                    .changed()
                {
                    app.user_toggle_select_all(on);
                }
            });
            header.col(|ui| { ui.strong("Dạng"); });
            header.col(|ui| { ui.strong("Folder"); });
            header.col(|ui| { ui.strong("Trạng thái"); });
            header.col(|ui| { ui.strong("Chi tiết / Lỗi"); });
            header.col(|ui| { ui.strong("Đối chiếu"); });
        })
        .body(|mut body| {
            for (idx, row) in filtered.iter().enumerate() {
                body.row(text_h, |mut tr| {
                    // Checkbox + shift-click range
                    tr.col(|ui| {
                        let mut on = app.selected_user_delete.contains(&row.id);
                        let hint = if shift_held {
                            "Shift+click để chọn RANGE từ invoice tick trước tới đây"
                        } else {
                            "Click: toggle. Shift+click: chọn range từ ô trước"
                        };
                        if ui.checkbox(&mut on, "").on_hover_text(hint).changed() {
                            app.user_toggle_select(idx, row.id, shift_held);
                        }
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
                        // Patch 37.63.19: nếu AI đã trích xuất xong (has_ai_data=true) →
                        // render folder dưới dạng BADGE clickable (xanh lá) → click mở
                        // dialog xem JSON. Nếu chưa → label text thường.
                        // Patch 37.63.34: badge folder compact với min_height vừa row.
                        if row.has_ai_data {
                            let btn = egui::Button::new(
                                RichText::new(format!("📋 {}", &row.folder_name))
                                    .color(if is_dark { Color32::from_rgb(134, 239, 172) }
                                           else { Color32::from_rgb(21, 128, 61) })
                                    .size(11.5).strong())
                                .fill(if is_dark { Color32::from_rgb(20, 58, 36) }
                                      else { Color32::from_rgb(220, 252, 231) })
                                .stroke(egui::Stroke::new(1.0_f32,
                                    if is_dark { Color32::from_rgb(34, 102, 60) }
                                    else { Color32::from_rgb(134, 239, 172) }))
                                .min_size(egui::vec2(0.0_f32, 22.0_f32))
                                .rounding(4.0_f32);
                            let r = ui.add(btn).on_hover_text(
                                format!("Click để xem JSON đã trích xuất\n{}", &row.pdf_path));
                            if r.clicked() {
                                app.open_ai_data_dialog(&row.invoice_no, &row.folder_name);
                            }
                        } else {
                            ui.add(egui::Label::new(
                                RichText::new(&row.folder_name).size(12.5))
                            ).on_hover_text(&row.pdf_path);
                        }
                    });
                    tr.col(|ui| { render_status_cell(ui, row, is_dark); });
                    tr.col(|ui| {
                        // Patch 37.63.7: hiện progress bar khi đang processing (WS update)
                        let is_processing = row.status.is_processing();
                        let has_issue = matches!(row.status,
                            InvoiceStatus::Error | InvoiceStatus::Warning)
                            || row.cross_warning.is_some()
                            || row.error_message.is_some();
                        if is_processing && (row.current_step.is_some() || row.progress_pct.is_some()) {
                            ui.horizontal(|ui| {
                                if let Some(pct) = row.progress_pct {
                                    ui.add(egui::ProgressBar::new(pct / 100.0_f32)
                                        .desired_width(70.0_f32)
                                        .text(format!("{:.0}%", pct)));
                                }
                                if let Some(step) = &row.current_step {
                                    ui.label(RichText::new(step)
                                        .small().color(Color32::from_rgb(130, 170, 230)));
                                }
                            });
                        } else if has_issue {
                            render_detail_cell(ui, row);
                        }
                    });
                    tr.col(|ui| {
                        let enabled = row.has_ai_data;
                        ui.add_enabled_ui(enabled, |ui| {
                            let btn = egui::Button::new(RichText::new("🔍 Đối chiếu")
                                .size(12.5).color(if enabled {
                                    Color32::from_rgb(90, 160, 230)
                                } else { Color32::GRAY }));
                            let r = ui.add(btn);
                            if !enabled {
                                r.clone().on_disabled_hover_text(
                                    "Cần AI trích xuất xong mới đối chiếu được");
                            } else if r.clicked() {
                                app.open_reconcile(row.id, &row.invoice_no);
                            }
                        });
                    });
                });
            }
            // Patch 37.63.11: empty filter (nhưng DB có invoice) → hiện hint trong table
            if filtered.is_empty() {
                body.row(40.0_f32, |mut tr| {
                    tr.col(|_ui| {});
                    tr.col(|_ui| {});
                    tr.col(|ui| {
                        ui.label(RichText::new("Không có kết quả phù hợp filter/search")
                            .color(Color32::GRAY).italics());
                    });
                });
            }
        });
}

fn render_status_cell(ui: &mut egui::Ui, row: &InvoiceRow, is_dark: bool) {
    // Warning: số vận đơn/invoice/TBHĐ không khớp
    if row.cross_warning.is_some() || row.status == InvoiceStatus::Warning {
        let msg = row.cross_warning.as_deref().unwrap_or("Số vận đơn không khớp");
        egui::Frame::none()
            .fill(Color32::from_rgb(255, 180, 60))
            .rounding(4.0)
            .inner_margin(egui::Margin::symmetric(8.0, 2.0))
            .show(ui, |ui| {
                ui.label(RichText::new("⚠ CẢNH BÁO").color(Color32::WHITE).strong().size(12.5));
            });
        ui.label(RichText::new(msg).color(Color32::from_rgb(220, 120, 40)).small());
        return;
    }
    // Patch 37.63.34: Done — badge emerald, text color on badge với contrast tốt
    if row.status == InvoiceStatus::Done {
        let (bg, fg, border) = (
            Color32::from_rgb(16, 94, 60),       // emerald-800
            Color32::from_rgb(220, 252, 231),    // emerald-100
            Color32::from_rgb(34, 139, 94),      // emerald-600
        );
        let label = if let Some(stt) = &row.so_to_khai {
            format!("📋 Tờ khai #{}", stt)
        } else {
            "✅ Đã tạo tờ khai".to_string()
        };
        egui::Frame::none()
            .fill(bg)
            .stroke(egui::Stroke::new(1.0_f32, border))
            .rounding(4.0_f32)
            .inner_margin(egui::Margin::symmetric(10.0_f32, 4.0_f32))
            .show(ui, |ui| {
                ui.label(RichText::new(label).color(fg).strong().size(11.5));
            });
        return;
    }
    // Patch 37.63.34: Error — red với style thống nhất
    if row.status == InvoiceStatus::Error {
        egui::Frame::none()
            .fill(Color32::from_rgb(127, 29, 29))         // red-900
            .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(220, 38, 38)))
            .rounding(4.0_f32)
            .inner_margin(egui::Margin::symmetric(10.0_f32, 4.0_f32))
            .show(ui, |ui| {
                ui.label(RichText::new("❌ Lỗi tạo tờ khai")
                    .color(Color32::from_rgb(254, 226, 226)).strong().size(11.5));
            });
        return;
    }
    // Patch 37.63.34: các status khác cũng wrap trong badge mảnh thống nhất.
    let (bg, fg, border) = match row.status {
        InvoiceStatus::Uploaded => (
            Color32::from_rgb(55, 65, 81),   // slate
            Color32::from_rgb(209, 213, 219),
            Color32::from_rgb(75, 85, 99),
        ),
        InvoiceStatus::Queued | InvoiceStatus::AiProcessing => (
            Color32::from_rgb(120, 53, 15),  // amber-900
            Color32::from_rgb(254, 215, 170),
            Color32::from_rgb(217, 119, 6),
        ),
        InvoiceStatus::Ready => (
            Color32::from_rgb(22, 78, 99),   // cyan-900
            Color32::from_rgb(207, 250, 254),
            Color32::from_rgb(8, 145, 178),
        ),
        InvoiceStatus::EcusProcessing => (
            Color32::from_rgb(30, 58, 138),  // blue-900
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
        .fill(bg)
        .stroke(egui::Stroke::new(1.0_f32, border))
        .rounding(4.0_f32)
        .inner_margin(egui::Margin::symmetric(10.0_f32, 4.0_f32))
        .show(ui, |ui| {
            ui.label(RichText::new(row.status.label_vi())
                .color(fg).strong().size(11.5));
        });
    let _ = is_dark;
}

fn render_detail_cell(ui: &mut egui::Ui, row: &InvoiceRow) {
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
}

/// Modal Đối chiếu — PLACEHOLDER layout FULL-SCREEN với light theme.
///
/// Patch 37.63.5:
///  - Nền trắng (light theme) vì sẽ preview PDF/ảnh/xlsx.
///  - Full screen: chiếm toàn bộ cửa sổ app.
///  - X đóng ở title bar (không tạo dòng heading riêng nữa).
///  - Số invoice nằm trong title của Window — bỏ heading inline.
///
/// Phase sau (khi AI trích xuất tọa độ xong) sẽ hiện:
///  - Bên trái: file tờ khai .xlsx (upload từ user hoặc load từ ECUS output).
///  - Bên phải: chứng từ gốc (SCI invoice / AWB / Notice).
///  - Hover field tờ khai → highlight bounding box bên phải chứng từ.
fn render_reconcile_modal(app: &mut ToKhaiApp, ctx: &egui::Context) {
    let Some(ref st) = app.reconcile_state.clone() else { return; };

    // Patch 37.63.5: Light-theme palette CHỈ cho modal này.
    let light_bg = Color32::from_rgb(252, 252, 253);
    let light_panel = Color32::from_rgb(244, 246, 249);
    let light_border = Color32::from_rgb(220, 224, 230);
    let light_text = Color32::from_rgb(30, 34, 42);
    let light_muted = Color32::from_rgb(110, 118, 130);

    // Window frame override — nền trắng + stroke nhẹ, không shadow (full-screen không cần).
    let window_frame = egui::Frame::window(&ctx.style())
        .fill(light_bg)
        .stroke(egui::Stroke::new(1.0_f32, light_border))
        .inner_margin(egui::Margin::same(14.0_f32))
        .shadow(egui::epaint::Shadow::NONE);

    // Window `.open(&mut bool)` sẽ tự thêm nút X ở góc phải title bar.
    // Khi user bấm X, `open` thành false → ta clear reconcile_state.
    let mut open = true;
    let screen = ctx.screen_rect();

    // Patch 37.63.33: modal size = screen - 40px mỗi bên (để X title bar không bị cắt
    // tràn right khi fixed_size = screen.size()). Anchor CENTER_CENTER cho cân đối.
    let modal_size = egui::vec2(
        (screen.width() - 40.0_f32).max(600.0_f32),
        (screen.height() - 40.0_f32).max(400.0_f32),
    );
    egui::Window::new(
            RichText::new(format!("🔍  Đối chiếu — Invoice #{}", st.invoice_no))
                .color(light_text).strong()
        )
        .open(&mut open)                       // X ở title bar (built-in)
        .collapsible(false)
        .resizable(false)
        .title_bar(true)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0_f32, 0.0_f32))
        .fixed_size(modal_size)
        .frame(window_frame)
        .show(ctx, |ui| {
            // Light visuals scope = bên trong modal này.
            *ui.visuals_mut() = egui::Visuals::light();
            ui.visuals_mut().widgets.noninteractive.bg_fill = light_panel;
            ui.visuals_mut().widgets.noninteractive.weak_bg_fill = light_panel;
            ui.visuals_mut().override_text_color = Some(light_text);
            // Patch 37.63.5: Bỏ heading inline, bỏ hàng "Đóng" riêng — X đã ở title bar.

            // Layout 2 cột full-height
            let avail_h = ui.available_height();
            ui.columns(2, |cols| {
                // ─── LEFT: file tờ khai .xlsx (placeholder) ───
                cols[0].group(|ui| {
                    ui.set_min_height(avail_h - 20.0_f32);
                    ui.vertical(|ui| {
                        ui.heading(RichText::new("📑 Tờ khai (.xlsx)").color(light_text));
                        ui.separator();
                        ui.add_space(8.0_f32);
                        ui.label(RichText::new(
                            "⚙ Phần render tờ khai .xlsx + tọa độ field\n\
                             sẽ được thêm sau khi:\n\n\
                             ① prompt AI lấy thêm tọa độ\n\
                             ② trích xuất số vận đơn + cross-check\n\
                             ③ dựng viewer + hover-highlight."
                        ).color(light_muted));
                        ui.add_space(20.0_f32);
                        ui.label(RichText::new("Bước này chỉ là KHUNG — để hình dung.")
                            .italics().color(Color32::from_rgb(200, 130, 30)));
                    });
                });

                // ─── RIGHT: chứng từ gốc (placeholder) ───
                cols[1].group(|ui| {
                    ui.set_min_height(avail_h - 20.0_f32);
                    ui.vertical(|ui| {
                        ui.heading(RichText::new("📄 Chứng từ gốc").color(light_text));
                        ui.separator();
                        ui.add_space(8.0_f32);
                        ui.horizontal(|ui| {
                            let _ = ui.selectable_label(true, "SCI (Invoice)");
                            let _ = ui.selectable_label(false, "AWB (Vận đơn)");
                            let _ = ui.selectable_label(false, "Notice (Hàng đến)");
                        });
                        ui.add_space(8.0_f32);
                        ui.label(RichText::new(
                            "⚙ Preview PDF/ảnh + highlight bounding box\n\
                             khi hover field bên trái."
                        ).color(light_muted));
                    });
                });
            });
        });

    // User bấm X trên title bar → open thành false → đóng modal.
    if !open {
        app.reconcile_state = None;
    }
}

/// Patch 37.63.6: Popup confirm xóa — hiện khi bấm nút 🗑 Xóa.
/// User phải bấm "Xóa" thêm lần nữa trong popup để confirm.
fn render_delete_confirm_popup(app: &mut ToKhaiApp, ctx: &egui::Context) {
    let Some(ids) = app.pending_user_delete.clone() else { return; };
    let n = ids.len();
    let mut do_delete = false;
    let mut cancel = false;

    egui::Window::new("🗑 Xóa invoice")
        .collapsible(false).resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0_f32, 0.0_f32))
        .default_width(420.0_f32)
        .show(ctx, |ui| {
            ui.add_space(6.0_f32);
            ui.label(RichText::new(format!(
                "Bạn có chắc muốn XÓA {} invoice đã chọn?", n
            )).size(14.0).strong());
            ui.add_space(4.0_f32);
            ui.label(RichText::new(
                "Hành động này sẽ xóa cả bản ghi + file trên server. Không khôi phục được."
            ).color(Color32::from_rgb(220, 150, 60)).size(12.5));
            ui.add_space(14.0_f32);
            ui.horizontal(|ui| {
                if ui.add(egui::Button::new(RichText::new("✕ Hủy").size(13.5))
                    .rounding(4.0)).clicked() { cancel = true; }
                ui.add_space(8.0_f32);
                if ui.add(egui::Button::new(RichText::new("🗑 Xóa").size(13.5)
                        .color(Color32::WHITE).strong())
                    .fill(Color32::from_rgb(220, 90, 90)).rounding(4.0))
                    .clicked() { do_delete = true; }
            });
            ui.add_space(4.0_f32);
        });

    if cancel { app.pending_user_delete = None; }
    if do_delete { app.action_user_delete_confirmed(); }
}

/// Patch 37.63.42: Popup USER khi WORKER hoàn tất 1 batch ECUS automation.
/// Layout copy từ ui_job_session_modal (all_done mode) nhưng content khác:
///  - Thay total_time / avg / median bằng "Lỗi đầu tiên" (invoice_no + message)
///  - Center màn hình, không auto-close, user bấm Đóng để dismiss
///  - Modal mới replace cái cũ (set state = Some mới trong WorkerMsg::EcusBatchDone)
fn render_ecus_batch_result_popup(app: &mut ToKhaiApp, ctx: &egui::Context) {
    let Some(ref result) = app.ecus_batch_result_popup.clone() else { return; };

    let mut close_now = false;
    let has_err = result.failed_count > 0;
    let title_text = if has_err {
        if result.success_count > 0 {
            "⚠  JOB WORKER hoàn tất"
        } else {
            "❌  JOB WORKER thất bại"
        }
    } else {
        "✅  JOB WORKER hoàn tất"
    };

    egui::Window::new(title_text)
        .collapsible(false).resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0_f32, 0.0_f32])
        .order(egui::Order::Foreground)
        .fixed_size([480.0_f32, if has_err { 320.0_f32 } else { 240.0_f32 }])
        .show(ctx, |ui| {
            // Title "🏁 Hoàn tất" sát window header
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("🏁  Hoàn tất").size(20.0).strong()
                    .color(if has_err {
                        Color32::from_rgb(230, 170, 60)
                    } else {
                        Color32::from_rgb(90, 200, 120)
                    }));
            });
            ui.add_space(10.0_f32);

            let label_color = Color32::from_rgb(160, 170, 190);
            let val_size = 15.0_f32;
            let total = result.success_count + result.failed_count;

            egui::Grid::new("ecus_batch_result_grid")
                .num_columns(2)
                .spacing([24.0_f32, 12.0_f32])
                .min_col_width(200.0_f32)
                .show(ui, |ui| {
                    ui.label(RichText::new("Tổng số tờ khai xử lý")
                        .size(13.0).color(label_color));
                    ui.label(RichText::new(total.to_string())
                        .size(val_size).strong()
                        .color(Color32::from_rgb(220, 230, 250)));
                    ui.end_row();

                    ui.label(RichText::new("✅ Thành công")
                        .size(13.0).color(label_color));
                    ui.label(RichText::new(result.success_count.to_string())
                        .size(val_size).strong()
                        .color(Color32::from_rgb(90, 200, 120)));
                    ui.end_row();

                    // Chỉ show "❌ Lỗi" row khi count > 0
                    if result.failed_count > 0 {
                        ui.label(RichText::new("❌ Lỗi")
                            .size(13.0).color(label_color));
                        ui.label(RichText::new(result.failed_count.to_string())
                            .size(val_size).strong()
                            .color(Color32::from_rgb(230, 100, 100)));
                        ui.end_row();

                        // Hiển thị thông tin lỗi ĐẦU TIÊN (các lỗi sau thường do lỗi đầu kéo theo)
                        if let Some(err_no) = &result.first_error_invoice_no {
                            ui.label(RichText::new("Invoice lỗi đầu tiên")
                                .size(13.0).color(label_color));
                            ui.label(RichText::new(format!("#{}", err_no))
                                .size(val_size).strong().monospace()
                                .color(Color32::from_rgb(230, 100, 100)));
                            ui.end_row();
                        }
                    }
                });

            // Mã lỗi detail (wrap full-width nếu dài)
            if has_err {
                if let Some(msg) = &result.first_error_message {
                    if !msg.trim().is_empty() {
                        ui.add_space(10.0_f32);
                        ui.separator();
                        ui.add_space(6.0_f32);
                        ui.label(RichText::new("Lý do lỗi đầu tiên:")
                            .size(12.5).color(label_color));
                        ui.add_space(4.0_f32);
                        egui::Frame::none()
                            .fill(Color32::from_rgb(45, 20, 20))
                            .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(120, 50, 50)))
                            .rounding(4.0_f32)
                            .inner_margin(egui::Margin::symmetric(10.0_f32, 6.0_f32))
                            .show(ui, |ui| {
                                ui.label(RichText::new(msg).size(12.5)
                                    .color(Color32::from_rgb(254, 200, 200)).monospace());
                            });
                    }
                }
            }

            ui.add_space(14.0_f32);
            ui.separator();
            ui.add_space(8.0_f32);

            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(
                            RichText::new("✓ Đóng").size(13.5).strong()
                                .color(Color32::WHITE))
                            .fill(Color32::from_rgb(34, 139, 94))
                            .min_size(egui::vec2(110.0_f32, 34.0_f32))
                            .rounding(6.0_f32))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        close_now = true;
                    }
                });
            });
        });

    if close_now {
        app.ecus_batch_result_popup = None;
    }
}

/// Patch 37.63.43: Convert ISO8601 UTC string → "HH:MM:SS dd/MM/yyyy" theo giờ VN (UTC+7).
/// Backend lưu Instant → serialize thành "2026-12-24T23:46:33.172975Z" (UTC).
/// USER muốn xem theo local VN.
fn format_iso_to_vn(iso: &str) -> String {
    match chrono::DateTime::parse_from_rfc3339(iso) {
        Ok(dt) => {
            let vn = dt.with_timezone(&chrono::FixedOffset::east_opt(7 * 3600).unwrap());
            vn.format("%H:%M:%S %d/%m/%Y").to_string()
        }
        Err(_) => iso.to_string(), // fallback: giữ nguyên nếu parse fail
    }
}
