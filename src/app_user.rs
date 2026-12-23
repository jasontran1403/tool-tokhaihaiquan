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

use crate::app::ToKhaiApp;
use crate::models::*;
use egui::{Color32, RichText};
use egui_extras::{Column, TableBuilder};

/// Render toàn bộ main window cho role USER.
pub fn render(app: &mut ToKhaiApp, ctx: &egui::Context) {
    // Drag-drop folder (USER cần upload)
    app.handle_dropped_files(ctx);

    // Header ở trên (reuse)
    egui::TopBottomPanel::top("user_header").exact_height(38.0).show(ctx, |ui| {
        ui.add_space(4.0);
        app.ui_header_bar(ui);
    });
    // Toolbar riêng cho USER: chỉ có Upload + Filter + Search
    egui::TopBottomPanel::top("user_toolbar").exact_height(44.0).show(ctx, |ui| {
        ui.add_space(4.0);
        render_user_toolbar(app, ui);
    });

    egui::TopBottomPanel::bottom("user_status").exact_height(28.0).show(ctx, |ui| {
        app.ui_status_bar(ui);
    });
    egui::TopBottomPanel::bottom("user_log").resizable(true)
        .default_height(140.0).min_height(80.0)
        .show(ctx, |ui| { app.ui_log(ui); });

    egui::CentralPanel::default().show(ctx, |ui| {
        render_user_table(app, ui);
    });

    // Reuse dialogs (upload / scan confirm / flow choice / Đối chiếu modal)
    app.ui_flow_choice_popup(ctx);
    app.ui_scan_confirm(ctx);
    app.ui_overwrite_confirm(ctx);
    app.ui_toast(ctx);
    app.ui_view_data(ctx);
    // Modal Đối chiếu (placeholder — phase sau sẽ có logic thật)
    render_reconcile_modal(app, ctx);
    // Patch 37.63: Popup notifications
    render_notification_popup(app, ctx);
}

/// Patch 37.63: Popup hiển thị notifications chưa đọc khi user mở app / login.
fn render_notification_popup(app: &mut ToKhaiApp, ctx: &egui::Context) {
    if !app.notification_popup_open { return; }
    let items = match &app.pending_notifications {
        Some(v) if !v.is_empty() => v.clone(),
        _ => {
            app.notification_popup_open = false;
            return;
        }
    };

    let mut dismiss = false;
    egui::Window::new("🔔 Thông báo mới")
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .default_width(560.0)
        .show(ctx, |ui| {
            ui.heading(format!("Bạn có {} thông báo chưa đọc", items.len()));
            ui.separator();
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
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
                                ui.label(RichText::new(ts.as_str())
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
                });
            });
        });

    if dismiss {
        app.dismiss_notification_popup();
    }
}

fn render_user_toolbar(app: &mut ToKhaiApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        // Button Upload folder
        if ui.button(RichText::new("📁  Upload hồ sơ").size(14.0)
            .color(Color32::from_rgb(90, 180, 110))).clicked()
        {
            app.action_add_folder(FlowType::Export);
        }
        // Patch 37.63.2: nút Refresh fetch lại invoice từ server
        if ui.button(RichText::new("🔄  Refresh").size(14.0)
            .color(Color32::from_rgb(90, 160, 230)))
            .on_hover_text("Tải lại danh sách hồ sơ từ server")
            .clicked()
        {
            app.sync_user_state_once();
        }
        ui.separator();

        // ───── Patch 37.63 Phase B: Notification bell với badge ─────
        let unread = app.pending_notifications.as_ref().map(|v| v.len()).unwrap_or(0);
        let bell_label = if unread > 0 {
            format!("🔔 {}", unread)
        } else {
            "🔔".to_string()
        };
        let bell_color = if unread > 0 {
            Color32::from_rgb(230, 170, 50)
        } else {
            Color32::GRAY
        };
        if ui.button(RichText::new(bell_label).size(14.0).color(bell_color).strong())
            .on_hover_text(if unread > 0 {
                format!("{} thông báo chưa đọc — click để xem", unread)
            } else {
                "Không có thông báo mới".to_string()
            })
            .clicked()
        {
            if unread > 0 {
                app.notification_popup_open = true;
            } else {
                // Rỗng → trigger re-fetch để chắc chắn sync với server
                app.sync_user_state_once();
            }
        }
        ui.separator();

        // Thông tin tổng số
        let total = app.rows_all_len();
        let (done, warning, error, pending) = app.rows_summary();
        ui.label(RichText::new(format!(
            "Tổng: {} | ✅ Done: {} | ⚠ Warning: {} | ❌ Lỗi: {} | ⏳ Chờ: {}",
            total, done, warning, error, pending
        )).color(Color32::GRAY).size(12.5));

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Search + Filter y hệt admin
            app.ui_filter_search(ui);
        });
    });
}

/// Table KHÔNG CÓ 2 cột checkbox, KHÔNG CÓ nút xử lý.
/// Thêm cột cuối "Đối chiếu" — mỗi row có nút 🔍.
fn render_user_table(app: &mut ToKhaiApp, ui: &mut egui::Ui) {
    let text_h = egui::TextStyle::Body.resolve(ui.style()).size + 10.0;
    let filtered: Vec<InvoiceRow> = app.filtered_rows_cloned();
    let is_dark = app.is_dark();

    TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::initial(100.0).at_least(80.0))    // Dạng
        .column(Column::initial(140.0).at_least(110.0))   // Số Invoice
        .column(Column::initial(290.0).at_least(180.0))   // Folder
        .column(Column::initial(200.0))                   // Trạng thái
        .column(Column::remainder().at_least(160.0))      // Chi tiết
        .column(Column::exact(110.0))                     // Đối chiếu
        .header(32.0, |mut header| {
            header.col(|ui| { ui.strong("Dạng"); });
            header.col(|ui| { ui.strong("Số Invoice"); });
            header.col(|ui| { ui.strong("Folder"); });
            header.col(|ui| { ui.strong("Trạng thái"); });
            header.col(|ui| { ui.strong("Chi tiết / Tiến độ"); });
            header.col(|ui| { ui.strong("Đối chiếu"); });
        })
        .body(|mut body| {
            for row in &filtered {
                body.row(text_h, |mut tr| {
                    tr.col(|ui| {
                        let (icon, text, color) = match row.flow {
                            FlowType::Import => ("📥", "Nhập khẩu", Color32::from_rgb(100, 140, 210)),
                            FlowType::Export => ("📤", "Xuất khẩu", Color32::from_rgb(70, 180, 110)),
                        };
                        ui.label(RichText::new(format!("{} {}", icon, text))
                            .color(color).size(12.0).strong());
                    });
                    tr.col(|ui| {
                        if row.has_ai_data {
                            let label = format!("👁 #{}", row.invoice_no);
                            let btn = egui::Button::new(RichText::new(label)
                                .color(Color32::from_rgb(70, 160, 230)).strong())
                                .fill(Color32::from_rgba_unmultiplied(70, 130, 180, 60))
                                .rounding(6.0);
                            if ui.add(btn)
                                .on_hover_text("Click để xem data AI đã trích xuất")
                                .clicked()
                            {
                                app.open_view_data(row.id, &row.invoice_no);
                            }
                        } else {
                            ui.monospace(&row.invoice_no);
                        }
                    });
                    tr.col(|ui| {
                        ui.label(&row.folder_name).on_hover_text(&row.pdf_path);
                    });
                    // Trạng thái: giữ nguyên hiển thị + badge "Tờ khai #<số>" khi Done
                    tr.col(|ui| {
                        render_status_cell(ui, row, is_dark);
                    });
                    // Chi tiết
                    tr.col(|ui| {
                        render_detail_cell(ui, row);
                    });
                    // ĐỐI CHIẾU — nút per-row
                    tr.col(|ui| {
                        let enabled = row.has_ai_data;
                        ui.add_enabled_ui(enabled, |ui| {
                            let btn = egui::Button::new(RichText::new("🔍 Đối chiếu")
                                .size(12.5)
                                .color(if enabled {
                                    Color32::from_rgb(90, 160, 230)
                                } else {
                                    Color32::GRAY
                                }));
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
            if filtered.is_empty() {
                body.row(40.0, |mut tr| {
                    tr.col(|ui| {
                        ui.label(RichText::new("Chưa có hồ sơ nào — bấm '📁 Upload hồ sơ' để bắt đầu")
                            .color(Color32::GRAY).italics());
                    });
                });
            }
        });
}

fn render_status_cell(ui: &mut egui::Ui, row: &InvoiceRow, is_dark: bool) {
    if row.cross_warning.is_some() || row.status == InvoiceStatus::Warning {
        let msg = row.cross_warning.as_deref().unwrap_or("Số vận đơn không khớp");
        egui::Frame::none()
            .fill(Color32::from_rgb(255, 180, 60))
            .rounding(4.0)
            .inner_margin(egui::Margin::symmetric(8.0, 2.0))
            .show(ui, |ui| {
                ui.label(RichText::new("⚠ WARNING").color(Color32::WHITE).strong().size(12.5));
            });
        ui.label(RichText::new(msg).color(Color32::from_rgb(220, 120, 40)).small());
        return;
    }
    if row.status == InvoiceStatus::Done {
        if let Some(stt) = &row.so_to_khai {
            egui::Frame::none()
                .fill(Color32::from_rgb(90, 180, 110))
                .rounding(4.0)
                .inner_margin(egui::Margin::symmetric(8.0, 2.0))
                .show(ui, |ui| {
                    ui.label(RichText::new(format!("📋 Tờ khai #{}", stt))
                        .color(Color32::WHITE).strong().size(12.5));
                });
            return;
        }
    }
    let fg = row.status.label_color(is_dark);
    ui.label(RichText::new(row.status.label_vi()).color(fg).strong());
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

/// Modal Đối chiếu — PLACEHOLDER layout full-screen.
/// Phase sau (khi AI trích xuất tọa độ xong) sẽ hiện:
///  - Bên trái: file tờ khai .xlsx (upload từ user hoặc load từ ECUS output).
///  - Bên phải: chứng từ gốc (SCI invoice / AWB / Notice).
///  - Hover field tờ khai → highlight bounding box bên phải chứng từ.
///  - Nếu field lấy từ file khác (vd NK có 3 file) → animation chuyển tab.
fn render_reconcile_modal(app: &mut ToKhaiApp, ctx: &egui::Context) {
    let Some(ref st) = app.reconcile_state.clone() else { return; };

    let mut close = false;
    egui::Window::new(format!("🔍 Đối chiếu — Invoice #{}", st.invoice_no))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
        .fixed_size(ctx.screen_rect().size() - egui::vec2(40.0, 60.0))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.heading(format!("Đối chiếu Invoice #{}", st.invoice_no));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button(RichText::new("✕ Đóng").size(14.0)).clicked() {
                        close = true;
                    }
                });
            });
            ui.separator();

            ui.columns(2, |cols| {
                // ─── LEFT: file tờ khai .xlsx (placeholder) ───
                cols[0].group(|ui| {
                    ui.set_min_height(600.0);
                    ui.vertical(|ui| {
                        ui.heading("📑 Tờ khai (.xlsx)");
                        ui.separator();
                        ui.add_space(8.0);
                        ui.label(RichText::new(
                            "⚙ Phần render tờ khai .xlsx + tọa độ field\n\
                             sẽ được thêm sau khi:\n\n\
                             ① Bước 1 (point 1): prompt AI lấy thêm tọa độ\n\
                             ② Bước 5: trích xuất số vận đơn + cross-check\n\
                             ③ Sau đó dựng viewer + hover-highlight."
                        ).color(Color32::GRAY));
                        ui.add_space(20.0);
                        ui.label(RichText::new("Bước này chỉ là KHUNG — để hình dung.")
                            .italics().color(Color32::from_rgb(200, 160, 60)));
                    });
                });

                // ─── RIGHT: chứng từ gốc (placeholder) ───
                cols[1].group(|ui| {
                    ui.set_min_height(600.0);
                    ui.vertical(|ui| {
                        ui.heading("📄 Chứng từ gốc");
                        ui.separator();
                        ui.add_space(8.0);
                        // Giả lập tab (nếu NK: SCI / AWB / Notice)
                        ui.horizontal(|ui| {
                            let _ = ui.selectable_label(true, "SCI (Invoice)");
                            let _ = ui.selectable_label(false, "AWB (Vận đơn)");
                            let _ = ui.selectable_label(false, "Notice (Hàng đến)");
                        });
                        ui.add_space(8.0);
                        ui.label(RichText::new(
                            "⚙ Preview PDF/ảnh + highlight bounding box\n\
                             khi hover field bên trái."
                        ).color(Color32::GRAY));
                    });
                });
            });
        });

    if close {
        app.reconcile_state = None;
    }
}
