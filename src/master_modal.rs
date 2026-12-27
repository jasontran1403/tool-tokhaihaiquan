//! HANDOFF v5 (M1 — R-M1-2): Modal "Quản lý Master Data".
//! Chọn file Excel (xlsx/xlsb/xls/xlsm) → chọn LOẠI (Nhập/Xuất) → upload lên
//! `POST /api/master_data/upload` → hiển thị "Đã thêm X, cập nhật Y, lỗi Z".
//!
//! Upload chạy trên thread riêng (không block UI), kết quả trả qua channel.
//! State sống trong `ToKhaiApp::master_modal`; action gọi method `app.start_master_upload`
//! (giữ truy cập `auth` trong app.rs).

use crate::app::ToKhaiApp;
use egui::{Color32, RichText};
use std::path::PathBuf;
use std::sync::mpsc::Receiver;

/// HANDOFF v5 (tối ưu upload): tiến độ insert/update master data (done, total) do backend
/// bắn qua WS ("master_upload_progress") → worker ws-handler cập nhật → modal hiển thị.
pub static MASTER_UPLOAD_PROGRESS: parking_lot::Mutex<Option<(u64, u64)>> =
    parking_lot::Mutex::new(None);

pub struct MasterModalState {
    pub open: bool,
    pub picked: Option<PathBuf>,
    pub busy: bool,
    /// Ok(summary) khi xong · Err(msg) khi lỗi.
    pub result: Option<Result<String, String>>,
    pub rx: Option<Receiver<Result<String, String>>>,
}

impl Default for MasterModalState {
    fn default() -> Self {
        Self { open: false, picked: None, busy: false, result: None, rx: None }
    }
}

pub fn render(app: &mut ToKhaiApp, ctx: &egui::Context) {
    if !app.master_modal.open { return; }

    // Drain kết quả upload (nếu thread đã xong).
    let drained = app.master_modal.rx.as_ref().and_then(|rx| rx.try_recv().ok());
    if let Some(r) = drained {
        app.master_modal.busy = false;
        app.master_modal.result = Some(r);
        app.master_modal.rx = None;
        *MASTER_UPLOAD_PROGRESS.lock() = None; // xong → clear tiến độ
    }

    // Snapshot cho closure (tránh mượn app 2 lần).
    let picked_name = app.master_modal.picked.as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string());
    let busy = app.master_modal.busy;
    let result = app.master_modal.result.clone();
    let has_pick = app.master_modal.picked.is_some();

    let mut pick = false;
    let mut close = false;
    let mut upload_type: Option<&'static str> = None;

    egui::Window::new("🗂 Quản lý Master Data")
        .collapsible(false).resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0_f32, 0.0_f32))
        .default_width(540.0_f32)
        .show(ctx, |ui| {
            ui.add_space(6.0_f32);
            ui.label(RichText::new(
                "Chọn file Excel master (NHẬP: sheet đầu, data từ dòng 3 — \
                 XUẤT: sheet 'master', data từ dòng 5), rồi chọn loại để nạp."
            ).size(12.5).color(Color32::from_rgb(150, 160, 175)));
            ui.add_space(10.0_f32);

            // 1) Chọn file
            ui.horizontal(|ui| {
                let enabled = !busy;
                ui.add_enabled_ui(enabled, |ui| {
                    if ui.add(egui::Button::new(RichText::new("📁 Chọn file Excel").size(13.0))
                            .rounding(4.0_f32)).clicked() {
                        pick = true;
                    }
                });
                match &picked_name {
                    Some(n) => ui.label(RichText::new(n).monospace().size(12.5)
                        .color(Color32::from_rgb(130, 200, 150))),
                    None => ui.label(RichText::new("(chưa chọn file)").italics()
                        .color(Color32::GRAY)),
                };
            });

            ui.add_space(12.0_f32);

            // 2) Chọn loại + upload
            if busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    // Tiến độ insert/update (nếu backend đã bắn WS progress).
                    match *MASTER_UPLOAD_PROGRESS.lock() {
                        Some((done, total)) if total > 0 => {
                            ui.add(egui::ProgressBar::new(done as f32 / total as f32)
                                .desired_width(180.0_f32)
                                .text(format!("{}/{}", done, total)));
                            ui.label(RichText::new("Đang nạp master data...").weak());
                        }
                        _ => {
                            ui.label(RichText::new("Đang đọc file + nạp master data lên server...").weak());
                        }
                    }
                });
            } else {
                ui.label(RichText::new("Loại dữ liệu:").size(12.5).strong());
                ui.add_space(4.0_f32);
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(has_pick, |ui| {
                        if ui.add(egui::Button::new(RichText::new("📥 NHẬP KHẨU").size(13.0)
                                .color(Color32::WHITE).strong())
                                .fill(Color32::from_rgb(100, 140, 210))
                                .min_size(egui::vec2(150.0_f32, 36.0_f32))
                                .rounding(4.0_f32)).clicked() {
                            upload_type = Some("nhap");
                        }
                        ui.add_space(8.0_f32);
                        if ui.add(egui::Button::new(RichText::new("📤 XUẤT KHẨU").size(13.0)
                                .color(Color32::WHITE).strong())
                                .fill(Color32::from_rgb(70, 180, 110))
                                .min_size(egui::vec2(150.0_f32, 36.0_f32))
                                .rounding(4.0_f32)).clicked() {
                            upload_type = Some("xuat");
                        }
                    });
                });
                if !has_pick {
                    ui.add_space(4.0_f32);
                    ui.label(RichText::new("↑ Chọn file trước khi nạp").italics()
                        .color(Color32::from_rgb(200, 150, 70)).size(11.5));
                }
            }

            // 3) Kết quả
            if let Some(res) = &result {
                ui.add_space(12.0_f32);
                ui.separator();
                ui.add_space(6.0_f32);
                match res {
                    Ok(summary) => {
                        egui::Frame::none()
                            .fill(Color32::from_rgb(20, 58, 36))
                            .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(34, 102, 60)))
                            .rounding(4.0_f32)
                            .inner_margin(egui::Margin::symmetric(10.0_f32, 8.0_f32))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical().max_height(220.0_f32).show(ui, |ui| {
                                    ui.label(RichText::new(summary).size(12.5)
                                        .color(Color32::from_rgb(180, 240, 200)));
                                });
                            });
                    }
                    Err(e) => {
                        ui.label(RichText::new(format!("❌ Lỗi: {}", e))
                            .color(Color32::from_rgb(230, 100, 100)).size(12.5));
                    }
                }
            }

            ui.add_space(14.0_f32);
            ui.separator();
            ui.add_space(6.0_f32);
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new(RichText::new("✕ Đóng").size(13.0))
                            .rounding(4.0_f32)).clicked() {
                        close = true;
                    }
                });
            });
        });

    if pick {
        if let Some(p) = rfd::FileDialog::new()
            .set_title("Chọn file master data (Excel)")
            .add_filter("Excel", &["xlsx", "xlsb", "xls", "xlsm"])
            .pick_file()
        {
            app.master_modal.picked = Some(p);
            app.master_modal.result = None;
        }
    }
    if let Some(t) = upload_type {
        if has_pick {
            *MASTER_UPLOAD_PROGRESS.lock() = None; // reset tiến độ trước khi nạp mới
            app.start_master_upload(t);
        }
    }
    if close {
        app.master_modal = MasterModalState::default();
    }
}
