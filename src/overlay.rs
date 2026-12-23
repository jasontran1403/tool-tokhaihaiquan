//! Overlay viewport nhỏ ở góc màn hình — hiện trạng thái pipeline khi có job đang chạy.

use crate::models::{ActiveJob, OverlaySnapshot};
use egui::{Color32, FontId, RichText, ViewportBuilder, ViewportId};
use parking_lot::Mutex;
use std::sync::Arc;

const OVERLAY_W: f32 = 360.0;
const OVERLAY_H_BASE: f32 = 90.0;
const OVERLAY_H_PER_JOB: f32 = 22.0;

pub fn render_overlay(ctx: &egui::Context, overlay: Arc<Mutex<OverlaySnapshot>>) {
    let snap = overlay.lock().clone();
    if snap.active_jobs.is_empty() {
        return;
    }

    let (pos_x, pos_y) = overlay_position();
    let height =
        OVERLAY_H_BASE + (snap.active_jobs.len().min(5) as f32) * OVERLAY_H_PER_JOB;

    let builder = ViewportBuilder::default()
        .with_title("Tool Status")
        .with_inner_size([OVERLAY_W, height])
        .with_position([pos_x, pos_y])
        .with_always_on_top()
        .with_decorations(false)
        .with_transparent(true)
        .with_mouse_passthrough(true)
        .with_resizable(false)
        .with_taskbar(false);

    ctx.show_viewport_deferred(
        ViewportId::from_hash_of("status_overlay"),
        builder,
        move |ctx, _class| {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
            let frame = egui::Frame::none()
                .fill(Color32::from_rgba_unmultiplied(18, 24, 36, 235))
                .rounding(10.0)
                .inner_margin(egui::Margin::same(12.0))
                .stroke(egui::Stroke::new(
                    1.0_f32,
                    Color32::from_rgba_unmultiplied(100, 160, 255, 180),
                ));
            egui::CentralPanel::default().frame(frame).show(ctx, |ui| {
                draw_content(ui, &snap);
            });
        },
    );
}

fn draw_content(ui: &mut egui::Ui, snap: &OverlaySnapshot) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("●")
                .color(Color32::from_rgb(70, 220, 110))
                .font(FontId::proportional(18.0)),
        );
        ui.label(
            RichText::new(format!("TOOL — Đang xử lý {} job", snap.active_jobs.len()))
                .color(Color32::WHITE)
                .font(FontId::proportional(13.0))
                .strong(),
        );
    });
    ui.add_space(6.0);

    for job in snap.active_jobs.iter().take(5) {
        draw_job(ui, job);
    }

    ui.add_space(4.0);
    let progress = if snap.total > 0 {
        snap.done as f32 / snap.total as f32
    } else {
        0.0
    };
    ui.add(
        egui::ProgressBar::new(progress)
            .text(format!("{}/{} invoice", snap.done, snap.total))
            .fill(Color32::from_rgb(70, 130, 220)),
    );
}

fn draw_job(ui: &mut egui::Ui, job: &ActiveJob) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!("• #{}", job.invoice_no))
                .color(Color32::from_rgb(220, 230, 255))
                .monospace()
                .size(11.5),
        );
        ui.label(
            RichText::new(job.stage.label_vi())
                .color(Color32::from_rgb(230, 180, 60))
                .size(11.0),
        );
        if let Some(pct) = job.progress_pct {
            ui.label(
                RichText::new(format!("{:.0}%", pct))
                    .color(Color32::from_rgb(140, 210, 255))
                    .size(11.0),
            );
        }
    });
}

#[cfg(windows)]
fn overlay_position() -> (f32, f32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN};
    let sw = unsafe { GetSystemMetrics(SM_CXSCREEN) } as f32;
    let x = (sw - OVERLAY_W - 20.0).max(0.0);
    (x, 20.0)
}

#[cfg(not(windows))]
fn overlay_position() -> (f32, f32) {
    (1200.0, 20.0)
}
