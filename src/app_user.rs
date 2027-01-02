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

use crate::app::{AiDataState, ToKhaiApp};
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
    render_worker_not_configured_popup(app, ctx);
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
                if ui.add(egui::Button::new(RichText::new("× Đóng").size(12.5))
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
/// Phase #13: Modal báo WORKER chưa cấu hình folder export tờ khai → không tạo được.
fn render_worker_not_configured_popup(app: &mut ToKhaiApp, ctx: &egui::Context) {
    if !app.worker_not_configured_popup { return; }
    let mut dismiss = false;
    egui::Window::new("⚠ WORKER chưa cấu hình folder tờ khai")
        .collapsible(false).resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0_f32, 0.0_f32))
        .default_width(520.0_f32)
        .show(ctx, |ui| {
            ui.add_space(6.0_f32);
            ui.label(RichText::new(
                "Không thể tạo tờ khai: máy WORKER chưa cấu hình folder export tờ khai của ECUS5."
            ).size(14.0).strong().color(Color32::from_rgb(220, 150, 60)));
            ui.add_space(10.0_f32);
            ui.label(RichText::new(
                "Trên máy WORKER, vào Dashboard → bấm nút \"📁 Cấu hình file Tờ khai\" \
                 → chọn folder ECUS5 export tờ khai (vd C:\\ECUSDATA\\Tempts), rồi thử tạo lại."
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
    if dismiss { app.worker_not_configured_popup = false; }
}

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
                        if ui.add(egui::Button::new(RichText::new("× Đóng").size(14.0)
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
                            // Bỏ icon trạng thái đứng đầu title (✅/⚠/❌/📋/🔔) vì đã có icon
                            // riêng bên trái → tránh lặp 2 icon.
                            let clean_title = n.title
                                .trim_start_matches(['✅', '⚠', '❌', '📋', '🔔', ' '])
                                .to_string();
                            ui.label(RichText::new(clean_title).strong().size(14.0));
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
                    if ui.add(egui::Button::new(RichText::new("× Đóng").size(13.0)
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
        // Tạo tờ khai chỉ cần xlsx (AI) → "Chờ tạo tờ khai" (Ready) VÀ "chờ OCR" (AiDoneWaitOcr)
        // đều tạo được. OCR chỉ phục vụ highlight đối chiếu, không cần để chạy ECUS.
        let n_creatable = sel_rows.iter().filter(|r| r.status.is_ready_to_create()).count();
        let n_err_sel = sel_rows.iter().filter(|r| r.status == InvoiceStatus::Error).count();
        let all_creatable = n_sel > 0 && n_creatable == n_sel;
        let all_error = n_sel > 0 && n_err_sel == n_sel;
        let job_active = app.user_job_active
            || frows.iter().any(|r| r.status == InvoiceStatus::EcusProcessing);
        ui.add_enabled_ui(all_creatable, |ui| {
            let r = ui.add(egui::Button::new(
                    RichText::new(format!("✅ Tạo tờ khai ({})", n_sel))
                        .size(13.0).color(Color32::WHITE).strong())
                .fill(if all_creatable { Color32::from_rgb(60, 170, 90) }
                      else { Color32::from_rgb(100, 100, 110) })
                .rounding(4.0)
                .min_size(egui::vec2(140.0_f32, BTN_HEIGHT)));
            if n_sel == 0 {
                r.on_disabled_hover_text("Tick chọn invoice đã trích xuất xong (có xlsx)");
            } else if !all_creatable {
                r.on_disabled_hover_text(
                    "Trong lựa chọn có invoice chưa trích xuất xong hoặc đang LỖI — lỗi thì dùng nút 'Xử lý lại'");
            } else if r.on_hover_text(
                "Gửi invoice đã trích xuất xong cho worker (có thể thêm khi đang chạy)").clicked() {
                app.action_user_create_tokhai();
            }
        });

        // Nút "Xử lý lại" cho invoice đang LỖI: reset error→ready + gửi lại worker.
        ui.add_enabled_ui(all_error, |ui| {
            let r = ui.add(egui::Button::new(
                    RichText::new(format!("🔄 Xử lý lại ({})", n_err_sel))
                        .size(13.0).color(Color32::WHITE).strong())
                .fill(if all_error { Color32::from_rgb(210, 140, 50) }
                      else { Color32::from_rgb(100, 100, 110) })
                .rounding(4.0)
                .min_size(egui::vec2(120.0_f32, BTN_HEIGHT)));
            if !all_error {
                r.on_disabled_hover_text("Chọn các invoice đang LỖI để xử lý lại");
            } else if r.on_hover_text(
                "Reset lỗi → chạy lại ECUS cho các invoice đã chọn").clicked() {
                app.action_user_reprocess_errors();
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
        .column(Column::exact(156.0_f32))                   // Đối chiếu (Phase #22: +20% cho badge)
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
                    // Phase #27: hover vào badge folder hoặc nút Đối chiếu → sáng cả dòng.
                    let mut row_left = f32::NAN;
                    let mut row_hover = false;
                    // Checkbox + shift-click range
                    tr.col(|ui| {
                        row_left = ui.max_rect().left();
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
                                format!("Click để mở ĐỐI CHIẾU data đã trích xuất\n{}", &row.pdf_path));
                            row_hover |= r.hovered();
                            if r.clicked() {
                                app.open_reconcile(row.id, &row.invoice_no);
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
                        // HANDOFF v5: nút này dành cho ĐỐI CHIẾU với TỜ KHAI NHÁP (.xlsx trên
                        // server) — Module 5, CHƯA triển khai. Đối chiếu data đã trích xuất thì
                        // click vào BADGE folder (xanh) ở cột Folder.
                        // Phase #15/#22: Đối chiếu tờ khai nháp. Chỉ bật khi Done. Nếu đã đánh
                        // dấu kết quả → hiện badge trạng thái (xanh=chính xác / cam=chưa); click
                        // vẫn mở lại đối chiếu.
                        let draft_ok = row.status == InvoiceStatus::Done;
                        let status = row.tokhai_reconcile_status.as_deref();
                        let (label, txt_col, fill) = match status {
                            Some("correct") => ("✓ Đối chiếu chính xác",
                                Color32::WHITE, Some(Color32::from_rgb(60, 150, 90))),
                            Some("incorrect") => ("⚠ Chưa chính xác",
                                Color32::WHITE, Some(Color32::from_rgb(220, 140, 50))),
                            _ => ("🔍 Đối chiếu nháp",
                                if draft_ok { Color32::from_rgb(90, 140, 200) }
                                else { Color32::from_rgb(140, 150, 165) }, None),
                        };
                        let mut btn = egui::Button::new(RichText::new(label).size(12.0).color(txt_col));
                        if let Some(f) = fill { btn = btn.fill(f).rounding(4.0); }
                        let r = ui.add_enabled(draft_ok, btn);
                        row_hover |= r.hovered();
                        if !draft_ok {
                            r.on_hover_text("Chỉ đối chiếu được sau khi WORKER tạo xong tờ khai (Done).");
                        } else if r.on_hover_text(
                            "Đối chiếu tờ khai nháp: bên trái tờ khai (PDF), bên phải chứng từ nguồn.")
                            .clicked()
                        {
                            app.open_reconcile_draft(row.id, &row.invoice_no, row.flow);
                        }
                        // Phase #27: tô sáng CẢ DÒNG (row_left → mép phải ô này) khi hover
                        // folder/Đối chiếu. Vẽ ở layer nền-giữa để không che chữ (alpha thấp).
                        if row_hover && row_left.is_finite() {
                            let cell = ui.max_rect();
                            let rect = egui::Rect::from_min_max(
                                egui::pos2(row_left, cell.top()),
                                egui::pos2(cell.right(), cell.bottom()));
                            let col = if is_dark { Color32::from_rgba_unmultiplied(120, 150, 210, 34) }
                                      else { Color32::from_rgba_unmultiplied(90, 140, 200, 30) };
                            let p = ui.ctx().layer_painter(egui::LayerId::new(
                                egui::Order::Middle, egui::Id::new("user_row_hl")));
                            p.rect_filled(rect, 3.0, col);
                        }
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
// ───────────────────── HANDOFF v5: màu badge nguồn + score ─────────────────────
fn recon_source_color(source: &str) -> Color32 {
    match source {
        "fixed"   => Color32::from_rgb(90, 110, 140),
        "rule"    => Color32::from_rgb(70, 130, 170),
        "extract" => Color32::from_rgb(130, 90, 180),
        "manual"  => Color32::from_rgb(200, 130, 40),
        "history" => Color32::from_rgb(40, 150, 140),
        "ai"      => Color32::from_rgb(40, 150, 80),
        _         => Color32::from_rgb(120, 120, 120),
    }
}
fn recon_score_color(score: i32) -> Color32 {
    if score >= 90 { Color32::from_rgb(46, 160, 80) }
    else if score >= 50 { Color32::from_rgb(210, 160, 40) }
    else { Color32::from_rgb(200, 70, 70) }
}

fn recon_trunc(s: &str, max: usize) -> String {
    if s.chars().count() > max {
        format!("{}…", s.chars().take(max.saturating_sub(1)).collect::<String>())
    } else { s.to_string() }
}

/// Vẽ 1 CARD field (ảnh 4): label + badge nguồn trên; ô value có viền dưới; chấm score.
fn recon_field_card(ui: &mut egui::Ui, f: &crate::models::RField, selected: bool,
                    card_w: f32, text_col: Color32, muted: Color32) -> egui::Response {
    let card_h = 60.0_f32;
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(card_w, card_h), egui::Sense::click());
    let p = ui.painter_at(rect);
    // nền card
    p.rect(rect, 6.0_f32,
        if selected { Color32::from_rgb(235, 242, 252) } else { Color32::from_rgb(252, 252, 253) },
        egui::Stroke::new(if selected { 1.4_f32 } else { 1.0_f32 },
            if selected { Color32::from_rgb(90, 140, 220) } else { Color32::from_rgb(222, 226, 232) }));
    let x = rect.left() + 10.0;
    // label (trên-trái)
    p.text(egui::pos2(x, rect.top() + 6.0), egui::Align2::LEFT_TOP, &f.label,
        egui::FontId::proportional(11.0), muted);
    // badge nguồn (trên-phải) + "+N"
    let mut badge = f.source_label().to_string();
    if let Some(alts) = &f.alts { if !alts.is_empty() { badge = format!("{} +{}", badge, alts.len()); } }
    p.text(egui::pos2(rect.right() - 9.0, rect.top() + 6.0), egui::Align2::RIGHT_TOP, &badge,
        egui::FontId::proportional(10.0), recon_source_color(&f.source));
    // ô value có viền
    let box_rect = egui::Rect::from_min_max(
        egui::pos2(rect.left() + 8.0, rect.top() + 24.0),
        egui::pos2(rect.right() - 8.0, rect.bottom() - 7.0));
    let empty = f.value.trim().is_empty();
    p.rect(box_rect, 4.0_f32,
        if empty { Color32::from_rgb(255, 250, 244) } else { Color32::from_rgb(248, 249, 251) },
        egui::Stroke::new(1.0_f32, Color32::from_rgb(226, 229, 235)));
    // chấm score (trong ô, bên phải)
    let mut val_right = box_rect.right() - 8.0;
    if let Some(sc) = f.score {
        if f.source != "manual" {
            let cy = box_rect.center().y;
            p.circle_filled(egui::pos2(box_rect.right() - 10.0, cy), 3.5, recon_score_color(sc));
            p.text(egui::pos2(box_rect.right() - 18.0, cy), egui::Align2::RIGHT_CENTER,
                format!("{}%", sc), egui::FontId::proportional(9.5), muted);
            val_right = box_rect.right() - 54.0;
        }
    }
    // value text (cắt vừa ô)
    let raw = if empty { "⌨ Cần nhập".to_string() } else { f.value.replace('\n', " / ") };
    let avail = (val_right - (box_rect.left() + 8.0)).max(20.0);
    let maxc = (avail / 6.6) as usize;
    let val = recon_trunc(&raw, maxc.max(4));
    p.text(egui::pos2(box_rect.left() + 8.0, box_rect.center().y), egui::Align2::LEFT_CENTER, &val,
        egui::FontId::proportional(13.0), if empty { muted } else { text_col });
    resp
}

fn render_reconcile_modal(app: &mut ToKhaiApp, ctx: &egui::Context) {
    if app.reconcile_state.is_none() { return; }
    let mut st = app.reconcile_state.take().unwrap();

    let light_bg = Color32::from_rgb(252, 252, 253);
    let light_border = Color32::from_rgb(220, 224, 230);
    let light_text = Color32::from_rgb(30, 34, 42);
    let light_muted = Color32::from_rgb(110, 118, 130);

    let window_frame = egui::Frame::window(&ctx.style())
        .fill(light_bg)
        .stroke(egui::Stroke::new(1.0_f32, light_border))
        // lề trong 4 phía rộng hơn để content không sát mép (top nhiều hơn cho header).
        .inner_margin(egui::Margin { left: 24.0, right: 24.0, top: 22.0, bottom: 22.0 })
        .rounding(egui::Rounding::same(10.0_f32))
        .shadow(egui::epaint::Shadow::NONE);

    let mut open = true;
    let screen = ctx.screen_rect();
    // chừa khoảng cách tới mép màn hình lớn hơn → modal không dính sát top/cạnh.
    let modal_size = egui::vec2(
        (screen.width() - 72.0_f32).max(700.0_f32),
        (screen.height() - 90.0_f32).max(440.0_f32),
    );

    let mut want_page: Option<(String, i32)> = None;
    let mut close_clicked = false;

    // Phím tắt trong modal đối chiếu:
    //  - ESC: đóng bảng đối chiếu (cả đối chiếu nháp lẫn đối chiếu click folder).
    //  - ← / →: chỉ ở chế độ nháp → chuyển đối chiếu nháp trước/sau.
    let (key_esc, key_left, key_right) = ctx.input(|i| {
        (
            i.key_pressed(egui::Key::Escape),
            i.key_pressed(egui::Key::ArrowLeft),
            i.key_pressed(egui::Key::ArrowRight),
        )
    });
    let nav_cur_id = st.invoice_id;
    let nav_is_draft = st.draft_mode;
    let mut nav_dir: i32 = 0;
    if nav_is_draft {
        if key_left { nav_dir = -1; }
        else if key_right { nav_dir = 1; }
    }
    if key_esc { close_clicked = true; }
    // Phase #22: hành động đánh dấu đối chiếu (Some(Some("correct"/"incorrect")) hoặc Some(None) = bỏ).
    let mut mark_action: Option<Option<String>> = None;
    let recon_inv_no = st.invoice_no.clone();
    let model_opt = st.model.clone();

    if st.cur_doc.is_none() {
        if let Some(m) = &model_opt {
            if let Some(d) = m.docs.iter().find(|d| d.kind == "pdf") {
                st.cur_doc = Some(d.id.clone());
                st.cur_page = 0;
            }
        }
    }

    // Tắt title-bar mặc định (dính sát mép) → tự vẽ header có margin + nút đóng.
    egui::Window::new(format!("recon-{}", st.invoice_no))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .title_bar(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0_f32, 0.0_f32))
        .fixed_size(modal_size)
        .frame(window_frame)
        .show(ctx, |ui| {
            *ui.visuals_mut() = egui::Visuals::light();
            ui.visuals_mut().override_text_color = Some(light_text);

            // Header tự vẽ: cách mép trên rõ ràng + tiêu đề + nút ✕.
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(2.0);
                ui.label(RichText::new(if st.draft_mode {
                        format!("🔍  Đối chiếu tờ khai nháp — Invoice #{}", st.invoice_no)
                    } else {
                        format!("🔍  Đối chiếu — Invoice #{}", st.invoice_no)
                    }).size(16.0).strong().color(light_text));
                // Phase #24: nút đánh dấu nằm TRÊN header (cố định, không trôi khi pan/scroll).
                // Dùng CHỮ thuần, không icon (✓/✗ bị thiếu glyph → ô vuông).
                if st.draft_mode {
                    ui.add_space(14.0);
                    let cur = model_opt.as_ref()
                        .and_then(|m| m.tokhai_reconcile_status.clone());
                    let is_c = cur.as_deref() == Some("correct");
                    let is_w = cur.as_deref() == Some("incorrect");
                    let bc = egui::Button::new(RichText::new("Chính xác").size(12.5)
                        .color(if is_c { Color32::WHITE } else { Color32::from_rgb(70, 150, 95) }))
                        .fill(if is_c { Color32::from_rgb(55, 150, 90) } else { Color32::from_rgb(232, 245, 236) })
                        .rounding(5.0).min_size(egui::vec2(0.0, 24.0));
                    if ui.add(bc).on_hover_text("Đánh dấu tờ khai đối chiếu CHÍNH XÁC").clicked() {
                        mark_action = Some(Some("correct".to_string()));
                    }
                    ui.add_space(4.0);
                    let bw = egui::Button::new(RichText::new("Chưa chính xác").size(12.5)
                        .color(if is_w { Color32::WHITE } else { Color32::from_rgb(200, 120, 40) }))
                        .fill(if is_w { Color32::from_rgb(220, 140, 50) } else { Color32::from_rgb(253, 244, 232) })
                        .rounding(5.0).min_size(egui::vec2(0.0, 24.0));
                    if ui.add(bw).on_hover_text("Đánh dấu tờ khai CHƯA chính xác").clicked() {
                        mark_action = Some(Some("incorrect".to_string()));
                    }
                    if cur.is_some() {
                        ui.add_space(4.0);
                        if ui.add(egui::Button::new(RichText::new("Bỏ đánh dấu").size(11.5)
                            .color(light_muted)).frame(false)).clicked() {
                            mark_action = Some(None);
                        }
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // "×" (U+00D7) có trong font mặc định — "✕" cũ bị thiếu glyph (hiện ô □).
                    if ui.add(egui::Button::new(RichText::new("×").size(20.0).color(light_muted))
                        .frame(false).min_size(egui::vec2(28.0, 28.0)))
                        .on_hover_text("Đóng").clicked() {
                        close_clicked = true;
                    }
                });
            });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);

            if st.loading {
                ui.vertical_centered(|ui| {
                    ui.add_space(60.0);
                    ui.spinner();
                    ui.label(RichText::new("Đang tải dữ liệu đối chiếu…").color(light_muted));
                });
                return;
            }
            if let Some(err) = &st.error {
                ui.add_space(40.0);
                ui.colored_label(Color32::from_rgb(200, 70, 70), format!("❌ Lỗi tải đối chiếu: {}", err));
                return;
            }
            let Some(model) = &model_opt else { return; };
            if !model.has_ai_data && !st.draft_mode {
                ui.add_space(40.0);
                ui.colored_label(light_muted, "Invoice này chưa trích xuất data — chưa có gì để đối chiếu.");
                return;
            }

            let avail_h = ui.available_height();
            // Tỉ lệ 2 cột: trái 52% / phải 48%
            let total_w = ui.available_width();
            let left_w = (total_w * 0.52).floor();

            ui.horizontal_top(|ui| {
                // ─────────── LEFT: form card grid + bảng hàng hóa ───────────
                ui.allocate_ui_with_layout(egui::vec2(left_w, avail_h),
                    egui::Layout::top_down(egui::Align::Min), |ui| {
                    // Mở modal → ép cuộn về đầu trang (egui nhớ offset cũ theo id_source).
                    // Phase #22: cuộn CẢ 2 chiều — draft render PDF tờ khai zoom lớn (tràn ngang).
                    let mut left_sa = egui::ScrollArea::both().id_source("recon_left")
                        .auto_shrink([false, false]);
                    // Phase #24: page-snap — mỗi nấc cuộn chuột trên pane trái = chuyển 1 trang.
                    let tk_n = if st.draft_mode {
                        model_opt.as_ref().map(|m| m.tokhai_page_count).unwrap_or(0)
                    } else { 0 };
                    if st.reset_scroll {
                        left_sa = left_sa.vertical_scroll_offset(0.0);
                        st.reset_scroll = false;
                        st.tk_page_idx = 0; st.tk_target_off = None;
                        st.tk_anim_off = 0.0; st.tk_scroll_accum = 0.0;
                    }
                    if st.draft_mode && tk_n > 1 {
                        let left_hover = ui.rect_contains_pointer(ui.available_rect_before_wrap());
                        let wheel_y = ctx.input(|i| i.raw_scroll_delta.y);
                        let scrolling = wheel_y.abs() > 0.5;
                        // 1 CỬ CHỈ cuộn (bất kể dài ngắn) = đúng 1 trang. Chỉ snap ở nấc đầu của
                        // cử chỉ; giữ tới khi người dùng ngừng cuộn hẳn mới cho cử chỉ kế.
                        if scrolling && left_hover && !st.tk_gesture_active && st.tk_target_off.is_none() {
                            if wheel_y < 0.0 {
                                st.tk_page_idx = (st.tk_page_idx + 1).min(tk_n as usize - 1);
                            } else {
                                st.tk_page_idx = st.tk_page_idx.saturating_sub(1);
                            }
                            st.tk_target_off = st.tk_page_tops.get(st.tk_page_idx).copied();
                            st.tk_gesture_active = true;
                        }
                        if !scrolling { st.tk_gesture_active = false; }
                    }
                    // Animate tới đỉnh trang mục tiêu (ghi đè cuộn liên tục của ScrollArea).
                    if let Some(target) = st.tk_target_off {
                        st.tk_anim_off += (target - st.tk_anim_off) * 0.35;
                        if (target - st.tk_anim_off).abs() < 1.0 {
                            st.tk_anim_off = target;
                            st.tk_target_off = None;
                        }
                        left_sa = left_sa.vertical_scroll_offset(st.tk_anim_off);
                        ctx.request_repaint();
                    } else if st.tk_gesture_active {
                        // Còn trong cử chỉ cuộn → GHIM ở trang hiện tại (không trôi quá trang).
                        if let Some(top) = st.tk_page_tops.get(st.tk_page_idx).copied() {
                            st.tk_anim_off = top;
                            left_sa = left_sa.vertical_scroll_offset(top);
                            ctx.request_repaint();
                        }
                    }
                    let sa_out = left_sa.show(ui, |ui| {
                        ui.add_space(2.0);
                        // Phase #19/#22: draft_mode → render PDF tờ khai nháp (doc "TOKHAI")
                        // + overlay các field (highlight sẵn; hover → pan nguồn bên phải) + đánh dấu.
                        if st.draft_mode {
                            let n = model.tokhai_page_count;
                            // Phase #24: nút đánh dấu đã chuyển lên header (cố định). Ở đây chỉ còn hướng dẫn.
                            ui.label(RichText::new("Di chuột vào field để xem nơi lấy dữ liệu bên phải. Cuộn để sang trang.")
                                .size(11.0).italics().color(light_muted));
                            ui.add_space(6.0);
                            if n <= 0 {
                                ui.add_space(16.0);
                                ui.colored_label(light_muted, "Chưa có file tờ khai hoặc không đọc được.");
                                return;
                            }
                            // Phase #22: zoom tờ khai +25% so với bề rộng pane cho dễ đọc
                            // (tràn ngang → left_sa cuộn ngang).
                            let pane_w = (ui.available_width() - 6.0).max(120.0) * 1.25;
                            // Phase #24: mốc đỉnh từng trang (content-space) để snap cuộn.
                            let content_top = ui.min_rect().top();
                            st.tk_page_tops.clear();
                            for p in 0..n {
                                // Trang 0 = 0.0 (hiện cả dòng hướng dẫn); trang sau = vị trí thật.
                                let ptop = if p == 0 { 0.0 } else { ui.cursor().top() - content_top };
                                st.tk_page_tops.push(ptop);
                                let key = ("TOKHAI".to_string(), p);
                                let Some(tex) = st.page_tex.get(&key).cloned() else {
                                    if want_page.is_none() { want_page = Some(key); }
                                    ui.add_space(14.0);
                                    ui.horizontal(|ui| {
                                        ui.spinner();
                                        ui.label(RichText::new(format!("Đang tải trang {}…", p + 1))
                                            .color(light_muted));
                                    });
                                    continue;
                                };
                                let nat = tex.size_vec2();
                                let scale = pane_w / nat.x.max(1.0);
                                let size = egui::vec2(nat.x * scale, nat.y * scale);
                                let img = ui.add(egui::Image::new(
                                    egui::load::SizedTexture::new(tex.id(), size)));
                                let rect = img.rect;
                                // ── overlay field boxes trên trang p ──
                                for sec in &model.sections {
                                    for f in &sec.fields {
                                        if f.tokhai_page != Some(p) { continue; }
                                        let Some([bx, by, bw2, bh]) = f.tokhai_bbox else { continue; };
                                        // Nới nhẹ cho đủ thấy nhưng KHÔNG che chữ.
                                        let pad = egui::vec2(2.5, 2.0);
                                        let br = egui::Rect::from_min_size(
                                            egui::pos2(rect.left() + bx as f32 * scale,
                                                       rect.top() + by as f32 * scale),
                                            egui::vec2(bw2 as f32 * scale, bh as f32 * scale))
                                            .expand2(pad);
                                        // Màu: XANH nếu lệch (vd trọng lượng XK bị cắt bớt);
                                        // xám nếu không có nguồn; còn lại theo score.
                                        let col = if f.tk_mismatch == Some(true) {
                                            Color32::from_rgb(40, 120, 220)
                                        } else if f.bbox.is_none() {
                                            Color32::from_rgb(150, 150, 155)
                                        } else {
                                            recon_score_color(f.score.unwrap_or(100))
                                        };
                                        let id = ui.make_persistent_id(("tkbox", &f.key, p));
                                        let resp = ui.interact(br, id, egui::Sense::hover());
                                        let hovered = resp.hovered();
                                        // Fill RẤT NHẠT để đọc được chữ bên dưới (như bút dạ quang),
                                        // viền rõ để nhận biết. Hover thì đậm hơn chút.
                                        let a = if hovered { 48 } else { 14 };
                                        ui.painter().rect(br, 2.0,
                                            Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), a),
                                            egui::Stroke::new(if hovered { 2.2_f32 } else { 1.0_f32 }, col));
                                        if hovered {
                                            resp.on_hover_text(format!("{}: {}", f.label, f.value));
                                            // Hover → chuyển pane phải tới nguồn + pan + highlight.
                                            if let (Some(doc), Some(pg), Some(sbb)) =
                                                (f.doc.clone(), f.page, f.bbox) {
                                                let changed = st.cur_doc.as_deref() != Some(doc.as_str())
                                                    || st.cur_page != pg
                                                    || st.hi.as_ref().map(|h| h.bbox) != Some(sbb);
                                                if changed {
                                                    st.cur_doc = Some(doc.clone());
                                                    st.cur_page = pg;
                                                    st.hi = Some(crate::app::ReconcileHi {
                                                        doc: doc.clone(), page: pg, bbox: sbb,
                                                        started: std::time::Instant::now(),
                                                        score: f.score.unwrap_or(100) });
                                                    st.scroll_once = true;
                                                    want_page = Some((doc, pg));
                                                }
                                            }
                                        }
                                    }
                                }
                                ui.add_space(8.0);
                            }
                            return;
                        }
                        for sec in &model.sections {
                            ui.add_space(10.0);
                            ui.label(RichText::new(&sec.title).size(14.5).strong()
                                .color(Color32::from_rgb(55, 65, 85)));
                            ui.add_space(4.0);
                            // grid responsive
                            let pane_w = ui.available_width();
                            let cols = ((pane_w / 232.0).floor() as usize).clamp(1, 5);
                            let gap = 8.0_f32;
                            let card_w = ((pane_w - gap * (cols as f32 - 1.0)) / cols as f32 - 0.5).max(120.0);
                            // Gói field vào các dòng, tôn trọng span (1 ô hoặc 2 ô) — wrap khi đầy.
                            let span_of = |f: &crate::models::RField| -> usize {
                                (f.span.unwrap_or(1).max(1) as usize).min(cols)
                            };
                            let mut rows: Vec<Vec<&crate::models::RField>> = Vec::new();
                            let mut cur: Vec<&crate::models::RField> = Vec::new();
                            let mut used = 0usize;
                            for f in &sec.fields {
                                let sp = span_of(f);
                                if used + sp > cols && !cur.is_empty() {
                                    rows.push(std::mem::take(&mut cur));
                                    used = 0;
                                }
                                cur.push(f);
                                used += sp;
                            }
                            if !cur.is_empty() { rows.push(cur); }
                            for row in rows {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = gap;
                                    for f in row {
                                        let sp = span_of(f);
                                        let w = card_w * sp as f32 + gap * (sp as f32 - 1.0);
                                        let selected = st.selected_key.as_deref() == Some(f.key.as_str());
                                        let resp = recon_field_card(ui, f, selected, w, light_text, light_muted);
                                        if let Some(note) = &f.note { resp.clone().on_hover_text(note); }
                                        if resp.clicked() {
                                            st.selected_key = Some(f.key.clone());
                                            if f.has_locator() {
                                                let doc = f.doc.clone().unwrap();
                                                let page = f.page.unwrap();
                                                st.cur_doc = Some(doc.clone());
                                                st.cur_page = page;
                                                st.hi = Some(crate::app::ReconcileHi {
                                                    doc: doc.clone(), page, bbox: f.bbox.unwrap(),
                                                    started: std::time::Instant::now(),
                                                    score: f.score.unwrap_or(100),
                                                });
                                                st.scroll_once = true;
                                                want_page = Some((doc, page));
                                            } else {
                                                st.hi = None;
                                            }
                                        }
                                    }
                                });
                                ui.add_space(gap);
                            }
                        }

                        // ─── Bảng hàng hóa ───
                        if !model.items.is_empty() {
                            ui.add_space(12.0);
                            ui.label(RichText::new(format!("Hàng hóa ({} dòng)", model.items.len()))
                                .size(14.5).strong().color(Color32::from_rgb(55, 65, 85)));
                            ui.add_space(4.0);
                            let full_w = ui.available_width();
                            // header
                            let _ = recon_item_row(ui, full_w, None, None, light_text, light_muted, true);
                            for it in &model.items {
                                // ô đang chọn của DÒNG này (key = "item-{idx}-{col}") → chỉ tô 1 ô.
                                let sel_col: Option<usize> = st.selected_key.as_deref().and_then(|k| {
                                    k.strip_prefix(&format!("item-{}-", it.idx))
                                        .and_then(|c| c.parse::<usize>().ok())
                                });
                                let (resp, col) = recon_item_row(ui, full_w, Some(it), sel_col, light_text, light_muted, false);
                                if let (true, Some(c)) = (resp.clicked(), col) {
                                    st.selected_key = Some(format!("item-{}-{}", it.idx, c));
                                    // bbox + score đúng Ô được click.
                                    let (bbox, cell_score) = it.cell(c);
                                    if let (Some(doc), Some(page), Some(bb)) =
                                        (it.doc.clone(), it.page, bbox) {
                                        st.cur_doc = Some(doc.clone());
                                        st.cur_page = page;
                                        st.hi = Some(crate::app::ReconcileHi {
                                            doc: doc.clone(), page, bbox: bb,
                                            started: std::time::Instant::now(),
                                            score: cell_score.unwrap_or(100) });
                                        st.scroll_once = true;
                                        want_page = Some((doc, page));
                                    } else { st.hi = None; }
                                }
                            }
                        }
                        ui.add_space(16.0);
                    });
                    // Phase #24: đồng bộ offset thật + trang hiện tại khi KHÔNG animate
                    // (để nấc cuộn kế đi đúng trang dù user đã cuộn tự do).
                    if st.draft_mode && st.tk_target_off.is_none() {
                        st.tk_anim_off = sa_out.state.offset.y;
                        if !st.tk_page_tops.is_empty() {
                            let off = st.tk_anim_off;
                            let mut idx = 0usize;
                            for (i, t) in st.tk_page_tops.iter().enumerate() {
                                if *t <= off + 4.0 { idx = i; }
                            }
                            st.tk_page_idx = idx;
                        }
                    }
                    let _ = &sa_out;
                });

                ui.add_space(10.0);

                // ─────────── RIGHT: preview chứng từ + highlight ───────────
                ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), avail_h),
                    egui::Layout::top_down(egui::Align::Min), |ui| {
                    // Tabs chứng từ + zoom
                    ui.horizontal(|ui| {
                        for d in &model.docs {
                            let sel = st.cur_doc.as_deref() == Some(d.id.as_str());
                            if ui.selectable_label(sel, &d.label).clicked() {
                                st.cur_doc = Some(d.id.clone());
                                st.cur_page = 0;
                                st.hi = None;
                            }
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            // Giữ nguyên glyph (các emoji này render OK); chỉ đồng đều size + spacing
                            // cho cân đối, và đưa góc xoay vào hover để toolbar KHÔNG nhảy layout.
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let zb = egui::vec2(26.0, 22.0);
                            if ui.add_sized(zb, egui::Button::new(RichText::new("➕").size(12.5))).clicked() {
                                st.zoom = (st.zoom + 0.15).min(3.0);
                            }
                            ui.label(RichText::new(format!("{}%", (st.zoom * 100.0) as i32))
                                .small().color(light_muted));
                            if ui.add_sized(zb, egui::Button::new(RichText::new("➖").size(12.5))).clicked() {
                                st.zoom = (st.zoom - 0.15).max(0.5);
                            }
                            ui.add_space(4.0);
                            // Xoay preview 90° (ảnh + highlight cùng xoay).
                            let rtip = if st.rot == 0 { "Xoay 90°".to_string() }
                                       else { format!("Xoay 90° (đang {}°)", st.rot as i32 * 90) };
                            if ui.add_sized(zb, egui::Button::new(RichText::new("🔄").size(12.5)))
                                .on_hover_text(rtip).clicked() {
                                st.rot = (st.rot + 1) % 4;
                            }
                        });
                    });
                    ui.separator();

                    // note nguồn field đang chọn
                    if let Some(k) = &st.selected_key {
                        if let Some(f) = model.sections.iter().flat_map(|s| &s.fields).find(|f| &f.key == k) {
                            if let Some(note) = &f.note {
                                ui.label(RichText::new(format!("ⓘ {}", note)).small()
                                    .color(Color32::from_rgb(90, 110, 140)));
                            }
                        }
                    }

                    let cur_doc = st.cur_doc.clone();
                    let cur_doc_meta = cur_doc.as_ref()
                        .and_then(|id| model.docs.iter().find(|d| &d.id == id));

                    match cur_doc_meta.map(|d| d.kind.as_str()) {
                        Some("pdf") => {
                            let doc_id = cur_doc.clone().unwrap();
                            let key = (doc_id.clone(), st.cur_page);
                            let tex = st.page_tex.get(&key).cloned();
                            let page_count = cur_doc_meta.map(|d| d.page_count).unwrap_or(1).max(1);
                            // bbox được backend tính trong KHÔNG GIAN page_size (owi/ocr_json).
                            // Lấy page_size trang hiện tại để scale highlight theo ĐÚNG hệ đó,
                            // KHÔNG theo kích thước thật của texture (có thể lệch dims với ocr_json
                            // → highlight lệch). 0 = không có → fallback về nat phía dưới.
                            let (pg_w, pg_h) = cur_doc_meta
                                .and_then(|d| d.page_sizes.get(st.cur_page as usize).copied())
                                .map(|p| (p[0] as f32, p[1] as f32))
                                .unwrap_or((0.0, 0.0));
                            if page_count > 1 {
                                ui.horizontal(|ui| {
                                    if ui.small_button("◀").clicked() && st.cur_page > 0 { st.cur_page -= 1; }
                                    ui.label(format!("Trang {}/{}", st.cur_page + 1, page_count));
                                    if ui.small_button("▶").clicked() && st.cur_page < page_count - 1 { st.cur_page += 1; }
                                });
                            }
                            // tính kích thước hiển thị TRƯỚC scroll (zoom theo pane width)
                            let pane_w = (ui.available_width() - 6.0).max(120.0);
                            egui::ScrollArea::both().id_source("recon_right")
                                .auto_shrink([false, false]).show(ui, |ui| {
                                match tex {
                                    Some(tex) => {
                                        let nat = tex.size_vec2();          // px gốc (w,h)
                                        let rot = (st.rot % 4) as usize;
                                        let ang = rot as f32 * std::f32::consts::FRAC_PI_2;
                                        let disp_w = pane_w * st.zoom;
                                        let scale = disp_w / nat.x.max(1.0);
                                        let base = egui::vec2(nat.x * scale, nat.y * scale); // size TRƯỚC xoay
                                        // Hệ số map bbox → ảnh hiển thị theo PAGE_SIZE (hệ của bbox),
                                        // KHÔNG theo nat. Nếu ảnh phục vụ lệch dims với ocr_json, ảnh vẫn
                                        // phủ kín base, còn bbox map theo page_size nên vẫn đúng vị trí.
                                        let pw = if pg_w > 1.0 { pg_w } else { nat.x };
                                        let ph = if pg_h > 1.0 { pg_h } else { nat.y };
                                        let sx = base.x / pw.max(1.0);
                                        let sy = base.y / ph.max(1.0);
                                        // khung chiếm chỗ SAU xoay (90°/270° thì đổi w↔h)
                                        let alloc = if rot % 2 == 1 { egui::vec2(base.y, base.x) } else { base };
                                        let (arect, _r) = ui.allocate_exact_size(alloc, egui::Sense::hover());
                                        let center = arect.center();
                                        // điểm trong "không gian ảnh hiển thị" (gốc trái-trên, size base) → màn hình
                                        let to_screen = |ix: f32, iy: f32| -> egui::Pos2 {
                                            let lx = ix - base.x / 2.0;
                                            let ly = iy - base.y / 2.0;
                                            let (s, c) = ang.sin_cos();
                                            egui::pos2(center.x + lx * c - ly * s, center.y + lx * s + ly * c)
                                        };
                                        // vẽ ảnh (quad có texture) xoay quanh tâm
                                        let mut mesh = egui::Mesh::with_texture(tex.id());
                                        let cs = [to_screen(0.0, 0.0), to_screen(base.x, 0.0),
                                                  to_screen(base.x, base.y), to_screen(0.0, base.y)];
                                        let uvs = [egui::pos2(0.0, 0.0), egui::pos2(1.0, 0.0),
                                                   egui::pos2(1.0, 1.0), egui::pos2(0.0, 1.0)];
                                        for i in 0..4 {
                                            mesh.vertices.push(egui::epaint::Vertex {
                                                pos: cs[i], uv: uvs[i], color: Color32::WHITE });
                                        }
                                        mesh.indices.extend_from_slice(&[0u32, 1, 2, 0, 2, 3]);
                                        ui.painter_at(arect).add(egui::Shape::mesh(mesh));
                                        let hi_data = st.hi.as_ref()
                                            .filter(|h| h.doc == doc_id && h.page == st.cur_page)
                                            .map(|h| (h.bbox, h.started, h.score));
                                        if let Some((bbox, started, hscore)) = hi_data {
                                            let [bx, by, bw, bh] = bbox;
                                            let pad = 5.0_f32;
                                            // 4 góc bbox (không gian ảnh) → màn hình, rồi lấy bao (xoay bội 90° vẫn vuông góc)
                                            let x0 = bx as f32 * sx - pad; let y0 = by as f32 * sy - pad;
                                            let x1 = (bx + bw) as f32 * sx + pad; let y1 = (by + bh) as f32 * sy + pad;
                                            let pts = [to_screen(x0, y0), to_screen(x1, y0),
                                                       to_screen(x1, y1), to_screen(x0, y1)];
                                            let minx = pts.iter().map(|p| p.x).fold(f32::MAX, f32::min);
                                            let maxx = pts.iter().map(|p| p.x).fold(f32::MIN, f32::max);
                                            let miny = pts.iter().map(|p| p.y).fold(f32::MAX, f32::min);
                                            let maxy = pts.iter().map(|p| p.y).fold(f32::MIN, f32::max);
                                            let hr = egui::Rect::from_min_max(
                                                egui::pos2(minx, miny), egui::pos2(maxx, maxy));
                                            let t = started.elapsed().as_secs_f32();
                                            let a = if t < 1.8 { (0.10 + 0.10 * (t * 5.0).sin().abs()).clamp(0.0, 0.22) } else { 0.08 };
                                            // Màu khung theo điểm định vị: xanh = đúng, cam = cảnh
                                            // báo (có thể sai ô), đỏ = định vị kém.
                                            let hc = recon_score_color(hscore);
                                            let fill = Color32::from_rgba_unmultiplied(
                                                hc.r(), hc.g(), hc.b(), (a * 255.0) as u8);
                                            ui.painter_at(arect).rect(hr, 3.0_f32, fill,
                                                egui::Stroke::new(3.0_f32, hc));
                                            if st.scroll_once {
                                                ui.scroll_to_rect(hr.expand(40.0), Some(egui::Align::Center));
                                                st.scroll_once = false;
                                            }
                                        }
                                    }
                                    None => {
                                        ui.add_space(40.0);
                                        ui.vertical_centered(|ui| {
                                            ui.spinner();
                                            ui.label(RichText::new("Đang tải ảnh chứng từ…").color(light_muted));
                                        });
                                        want_page = Some(key.clone());
                                    }
                                }
                            });
                        }
                        Some("text") => {
                            ui.add_space(20.0);
                            ui.colored_label(light_muted,
                                "Chứng từ dạng văn bản — chưa render được ảnh (convert PDF lỗi).");
                        }
                        _ => {
                            ui.add_space(20.0);
                            ui.colored_label(light_muted, "Chọn một chứng từ để xem, hoặc click field bên trái.");
                        }
                    }
                });
            });
        });

    if close_clicked { open = false; }

    // Điều hướng ← / → sang đối chiếu nháp trước/sau: mở dialog mới (thay st cũ). st cũ bị drop.
    if open && nav_dir != 0 && nav_is_draft {
        if let Some((id, no, flow)) = app.reconcile_draft_neighbor(nav_cur_id, nav_dir) {
            if id != nav_cur_id {
                drop(st); // giải phóng texture của dialog hiện tại
                app.open_reconcile_draft(id, &no, flow);
                ctx.request_repaint();
                return;
            }
        }
    }

    if open {
        if want_page.is_none() {
            if let Some(doc) = st.cur_doc.clone() {
                let key = (doc.clone(), st.cur_page);
                let is_pdf = model_opt.as_ref()
                    .map(|m| m.docs.iter().any(|d| d.id == doc && d.kind == "pdf"))
                    .unwrap_or(false);
                if is_pdf && !st.page_tex.contains_key(&key) { want_page = Some(key); }
            }
        }
        let animating = st.hi.as_ref().map_or(false, |h| h.started.elapsed().as_secs_f32() < 1.9);
        app.reconcile_state = Some(st);
        if let Some((d, p)) = want_page { app.request_reconcile_page(&d, p); }
        if animating { ctx.request_repaint(); }
    } else {
        app.reconcile_state = None;
        // Phase #20: đóng Đối chiếu → hiện kết quả JOB đã hoãn (nếu có).
        if let Some(res) = app.pending_ecus_result.take() {
            app.ecus_batch_result_popup = Some(res);
            ctx.request_repaint();
        }
    }
    // Phase #24: click nút đánh dấu → MỞ POPUP XÁC NHẬN (không lưu ngay).
    if let Some(st_opt) = mark_action {
        app.tokhai_mark_confirm = Some((recon_inv_no.clone(), st_opt));
        ctx.request_repaint();
    }
    render_tokhai_mark_confirm(app, ctx);
}

/// Phase #24: popup xác nhận đánh dấu kết quả đối chiếu tờ khai.
pub fn render_tokhai_mark_confirm(app: &mut ToKhaiApp, ctx: &egui::Context) {
    let Some((no, status)) = app.tokhai_mark_confirm.clone() else { return; };
    let (verb, col) = match status.as_deref() {
        Some("correct")   => ("ĐÚNG — Đối chiếu chính xác", Color32::from_rgb(55, 150, 90)),
        Some("incorrect") => ("SAI — Tờ khai chưa chính xác", Color32::from_rgb(210, 130, 45)),
        _                 => ("Bỏ đánh dấu (về trạng thái nháp)", Color32::from_rgb(120, 125, 135)),
    };
    let mut ok = false;
    let mut cancel = false;
    egui::Window::new("xn_mark")
        .title_bar(false)
        .resizable(false)
        .collapsible(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .fixed_size(egui::vec2(380.0, 0.0))
        .show(ctx, |ui| {
            ui.visuals_mut().override_text_color = Some(Color32::from_rgb(30, 34, 42));
            ui.add_space(6.0);
            ui.label(RichText::new("Xác nhận đánh dấu").size(16.0).strong()
                .color(Color32::from_rgb(30, 34, 42)));
            ui.add_space(8.0);
            ui.label(RichText::new(format!("Invoice #{}", no)).size(12.5)
                .color(Color32::from_rgb(110, 116, 126)));
            ui.add_space(4.0);
            ui.label(RichText::new(verb).size(14.0).strong().color(col));
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let b_ok = egui::Button::new(RichText::new("Xác nhận").size(13.0).color(Color32::WHITE))
                        .fill(col).rounding(6.0).min_size(egui::vec2(96.0, 32.0));
                    if ui.add(b_ok).clicked() { ok = true; }
                    ui.add_space(8.0);
                    let b_cancel = egui::Button::new(RichText::new("Hủy").size(13.0)
                        .color(Color32::from_rgb(90, 95, 105)))
                        .fill(Color32::from_rgb(236, 238, 242)).rounding(6.0)
                        .min_size(egui::vec2(80.0, 32.0));
                    if ui.add(b_cancel).clicked() { cancel = true; }
                });
            });
            ui.add_space(4.0);
        });
    if ok {
        app.action_mark_tokhai_reconcile(&no, status.as_deref());
        app.tokhai_mark_confirm = None;
        ctx.request_repaint();
    } else if cancel {
        app.tokhai_mark_confirm = None;
        ctx.request_repaint();
    }
}

/// 1 dòng bảng hàng hóa (header nếu it=None). Trả (response, cột được click 0..5).
fn recon_item_row(ui: &mut egui::Ui, full_w: f32, it: Option<&crate::models::RItem>,
                  sel_col: Option<usize>, text_col: Color32, muted: Color32, header: bool)
                  -> (egui::Response, Option<usize>) {
    let h = if header { 24.0_f32 } else { 30.0_f32 };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(full_w, h), egui::Sense::click());
    let p = ui.painter_at(rect);
    // cột: STT | Part number | Mô tả | SL | Trị giá | X.xứ
    let cols = [0.0_f32, 0.07, 0.34, 0.66, 0.78, 0.92, 1.0];
    let xs: Vec<f32> = cols.iter().map(|c| rect.left() + full_w * *c).collect();
    // nền: header xám; dòng thường chỉ sáng khi hover (KHÔNG tô nguyên dòng khi chọn nữa).
    let bg = if header { Color32::from_rgb(238, 241, 246) }
             else if resp.hovered() { Color32::from_rgb(246, 248, 250) }
             else { Color32::TRANSPARENT };
    p.rect_filled(rect, 3.0_f32, bg);
    // TÔ NỀN Ô ĐƯỢC CHỌN (vẽ trước chữ) — chỉ đúng 1 ô, không phải cả dòng.
    let cell_rect = |i: usize| egui::Rect::from_min_max(
        egui::pos2(xs[i] + 1.0, rect.top() + 2.0),
        egui::pos2(xs[i + 1] - 1.0, rect.bottom() - 2.0));
    if let Some(c) = sel_col {
        if c < 6 {
            p.rect_filled(cell_rect(c), 3.0_f32, Color32::from_rgb(225, 236, 252));
        }
    }
    p.line_segment([egui::pos2(rect.left(), rect.bottom()), egui::pos2(rect.right(), rect.bottom())],
        egui::Stroke::new(0.5_f32, Color32::from_rgb(228, 231, 236)));
    let font = egui::FontId::proportional(if header { 10.5 } else { 11.5 });
    let col = if header { muted } else { text_col };
    let cy = rect.center().y;
    // chừa chỗ bên phải mỗi ô cho chấm score (giống card field) ở dòng dữ liệu.
    let dot_reserve = if header { 0.0_f32 } else { 13.0_f32 };
    let cell = |p: &egui::Painter, i: usize, s: &str, strong: bool| {
        let w = xs[i + 1] - xs[i] - 8.0 - dot_reserve;
        let maxc = (w / 6.2) as usize;
        let t = recon_trunc(s, maxc.max(2));
        let f = if strong { egui::FontId::proportional(if header {10.5} else {11.5}) } else { font.clone() };
        p.text(egui::pos2(xs[i] + 4.0, cy), egui::Align2::LEFT_CENTER, &t, f, col);
    };
    if header {
        for (i, s) in ["#", "Part number", "Mô tả hàng", "SL", "Trị giá", "X.xứ"].iter().enumerate() {
            cell(&p, i, s, true);
        }
    } else if let Some(it) = it {
        cell(&p, 0, &it.idx.to_string(), false);
        cell(&p, 1, &it.part_number, true);
        cell(&p, 2, &it.description, false);
        cell(&p, 3, &it.so_luong, false);
        cell(&p, 4, &it.tri_gia, false);
        cell(&p, 5, &it.xuat_xu, false);
        // Chấm điểm RIÊNG từng ô — CÙNG KIỂU chấm trên card field (bán kính 3.5, canh giữa
        // chiều dọc, nằm sát mép phải ô). Ô định vị được mới có chấm; màu theo điểm.
        for col in 1..6usize {
            let (bbox, sc) = it.cell(col);
            if let (Some(_), Some(s)) = (bbox, sc) {
                p.circle_filled(egui::pos2(xs[col + 1] - 7.0, cy), 3.5, recon_score_color(s));
            }
        }
    }
    // VIỀN ô được chọn (vẽ sau chữ để nổi lên trên).
    if let Some(c) = sel_col {
        if c < 6 {
            p.rect_stroke(cell_rect(c), 3.0_f32, egui::Stroke::new(1.6_f32, Color32::from_rgb(40, 120, 220)));
        }
    }
    // xác định ô được click theo vị trí con trỏ
    let mut clicked_col = None;
    if resp.clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            for i in 0..6usize {
                if pos.x >= xs[i] && pos.x < xs[i + 1] { clicked_col = Some(i); break; }
            }
        }
    }
    (resp, clicked_col)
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
                if ui.add(egui::Button::new(RichText::new("× Hủy").size(13.5))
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
    // 1) RFC3339 (UTC từ backend / Utc::now().to_rfc3339()) → đổi sang giờ VN (+7).
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(iso) {
        let vn = dt.with_timezone(&chrono::FixedOffset::east_opt(7 * 3600).unwrap());
        return vn.format("%H:%M:%S %d/%m/%Y").to_string();
    }
    // 2) Naive "YYYY-MM-DD HH:MM:SS" (dữ liệu cũ/local) → coi như đã là giờ VN, chỉ đổi format.
    if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(iso, "%Y-%m-%d %H:%M:%S") {
        return ndt.format("%H:%M:%S %d/%m/%Y").to_string();
    }
    iso.to_string() // fallback: giữ nguyên nếu không parse được
}
