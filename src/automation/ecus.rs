//! EcusDriver — điều khiển ECUS5-VNACCS 2018 qua UI Automation.
//! Windows-only.
//!
//! Patch 34 changes:
//!   - Revert set_field về ValuePattern-only (Patch 27 style) — proven work
//!   - set_field_in_section cũng ValuePattern-only
//!   - THÊM set_field_masked() — keyboard typing cho VB6 masked numeric
//!     Dùng cho: Số lượng kiện, Tổng trọng lượng
//!   - Giữ fix F6 click grid
//!   - Giữ scroll xuống bottom cho Vận chuyển section
//!   - Bỏ structural lookup (đôi khi trả wrong element)
//! test test

#![cfg(windows)]

use super::dialog::{self, HandledDialog};
use super::flight_rules;
use super::locator::{Locator, get_rect};
// Patch 37.63.40: timing instrumentation — ghi log ms chi tiết vào file .txt
use super::timing::{self, StepKind};
use crate::api_client::AiExtractData;
use crate::models::{Carrier, EcusStartStep, FinalAction, FlowType};
use anyhow::{anyhow, Result};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;
use uiautomation::UIAutomation;

/// Patch 37.44: Version ECUS5 — khác version → khác label dialog Excel.
#[derive(Debug, Clone)]
enum EcusVersion {
    /// 6.0.264 (máy cũ/server): "Nhập danh mục hàng từ tập tin", nút "Ghi"
    V264,
    /// 6.0.268 (máy mới): "Nhập danh sách hàng từ file Excel", nút "Thực hiện"
    V268,
    /// Khác (mới hơn) — throw lỗi để app.rs show popup liên hệ IT
    Unknown(String),
}

/// Parse "Version: X.Y.Z" từ title ECUS5.
/// Ví dụ: "ECUS5-VNACCS 2018 ... Version: 6.0.268 Lastupdate: ..." → Some("6.0.268")
fn parse_version_from_title(title: &str) -> Option<String> {
    let marker = "Version:";
    let idx = title.find(marker)?;
    let rest = &title[idx + marker.len()..];
    let rest = rest.trim_start();
    // Lấy token tới whitespace đầu tiên
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let ver = rest[..end].trim();
    if ver.is_empty() { None } else { Some(ver.to_string()) }
}

pub struct EcusResult {
    pub popups_handled: Vec<HandledDialog>,
    pub saved_ok: bool,
    /// Patch 37.62: STT tờ khai (đọc từ edit cạnh label "STT:" sau Click Ghi thành công).
    pub so_to_khai: Option<String>,
    /// Phase #11: Đường dẫn file tờ khai (ToKhaiHQ7N_/X_.xls(x)) đã "In TK" + CẮT
    /// về folder của invoice. None nếu In TK fail hoặc không tìm thấy file export.
    /// Worker sẽ dùng path này để đẩy ngược file lên server sau khi xong job.
    pub tokhai_file: Option<String>,
}

pub struct EcusDriver {
    uia: UIAutomation,
    /// Shared stop flag — UI thread set true khi user bấm Ngưng.
    /// Kiểm tra giữa mỗi nhóm field để dừng sớm.
    stopped: Arc<AtomicBool>,
}

impl EcusDriver {
    pub fn new(stopped: Arc<AtomicBool>) -> Result<Self> {
        let uia = UIAutomation::new()
            .map_err(|e| anyhow!("Khởi tạo UIAutomation fail: {}", e))?;
        // Patch 37.40: Expose stopped flag cho dialog.rs handle_all_popups chờ popup có interrupt check
        let _ = dialog::STOP_FLAG.set(stopped.clone());
        Ok(Self { uia, stopped })
    }

    /// Kiểm tra stop flag. Trả Err nếu user đã bấm dừng.
    fn check_stopped(&self) -> Result<()> {
        if self.stopped.load(Ordering::SeqCst) {
            use crate::models::{ui_log, LogLevel};
            ui_log(LogLevel::Warn, "⏸ User đã bấm dừng — abort pipeline".to_string());
            Err(anyhow!("Pipeline bị dừng bởi user"))
        } else {
            Ok(())
        }
    }

    pub fn open_eda(&self) -> Result<Locator> {
        let __t_open_eda = std::time::Instant::now();
        let __r = self.open_eda_impl();
        timing::record_step("open_eda", "Form.EDA", StepKind::Full,
            __t_open_eda.elapsed().as_millis(), __r.is_ok(),
            match &__r { Err(e) => format!("err={}", e), Ok(_) => String::new() }.as_str());
        __r
    }

    fn open_eda_impl(&self) -> Result<Locator> {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        // Patch 37.25: Nếu form EDA ĐÃ MỞ SẴN → dùng lại.
        if let Ok(existing) = Locator::attach("Tờ khai xuất khẩu - Export declaration") {
            ui_log_info("[open_eda] Form EDA đã mở sẵn → dùng lại (bỏ qua mở mới)");
            let _ = ensure_window_maximized(&existing);
            // Patch 37.63.45: pre-warm snapshot — tránh 4s lag ở field đầu
            self.prewarm_form_snapshot(&existing, "EDA");
            return Ok(existing);
        }

        // Patch 37.43: Nếu form NHẬP khẩu (IDA) đang mở nhầm → ĐÓNG trước khi mở EDA.
        if let Ok(wrong) = Locator::attach("Tờ khai nhập khẩu - Import declaration") {
            ui_log(LogLevel::Warn,
                "[open_eda] ⚠ Form IDA đang mở nhầm → đóng trước khi mở EDA");
            let _ = self.close_form_window(&wrong, "IDA");
            thread::sleep(Duration::from_millis(300)); // Patch 37.63.45: 500→300ms
        }

        // Chưa có form → mở mới qua menu.
        ui_log_info("[open_eda] Mở form EDA qua menu");
        let main = Locator::attach_main_only()?;
        main.focus_main()?;
        thread::sleep(Duration::from_millis(80)); // Patch 37.63.45: 150→80ms
        send_key(VK_ESCAPE)?;
        thread::sleep(Duration::from_millis(50)); // Patch 37.63.45: 100→50ms
        send_alt_combo(VK_T)?;
        // Patch 37.63.45: 400→200ms. Menu dropdown xuất hiện < 150ms; nếu invoke_name
        // fail thì retry path bên dưới sẽ handle. Tiết kiệm 200ms × 5 invoice = 1s/JOB.
        thread::sleep(Duration::from_millis(200));
        // Patch 37.47: Retry menu item nếu Alt+T miss (focus bị mất do invoice trước)
        let menu_item = "Đăng ký mới tờ khai xuất khẩu (EDA)";
        if let Err(e1) = main.invoke_name(menu_item) {
            ui_log(LogLevel::Warn, format!(
                "[open_eda] Menu lần 1 fail ({}), retry Alt+T", e1));
            let _ = send_key(VK_ESCAPE);
            thread::sleep(Duration::from_millis(200)); // 300→200ms
            let _ = dialog::handle_all_popups(&self.uia, 2_000);
            main.focus_main()?;
            thread::sleep(Duration::from_millis(150)); // 250→150ms
            send_alt_combo(VK_T)?;
            thread::sleep(Duration::from_millis(400)); // 700→400ms
            main.invoke_name(menu_item)?;
        }

        let t_open = std::time::Instant::now();
        let form = attach_form_with_retry("Tờ khai xuất khẩu - Export declaration")?;
        let open_ms = t_open.elapsed().as_millis();
        let t_max = std::time::Instant::now();
        ensure_window_maximized(&form)?;
        let max_ms = t_max.elapsed().as_millis();
        // Patch 37.63.45: Pre-warm snapshot ngay sau maximize. Lý do: lần find_edit_after_label
        // ĐẦU TIÊN trên form mới mất ~3-4s để UIA walk toàn descendants (snapshot build).
        // Dời chi phí 3-4s này sang open_eda để không ăn vào field "Mã loại hình" đầu.
        // Field đầu sau khi pre-warm chỉ còn ~50ms thay vì 3-4s.
        let t_warm = std::time::Instant::now();
        self.prewarm_form_snapshot(&form, "EDA");
        ui_log_info(format!("[open_eda] Mở form xong | chờ form {}ms, maximize {}ms, pre-warm snapshot {}ms",
            open_ms, max_ms, t_warm.elapsed().as_millis()));
        Ok(form)
    }

    /// Patch 37.63.45: Pre-warm snapshot — chạy 1 lần find_edit_after_label dummy để
    /// trigger UIA quét toàn bộ descendants + build snapshot (patch 37.26). Sau đó các
    /// set_field tiếp theo khớp qua snapshot in-memory, không gọi UIA nữa → FIND ~0ms.
    /// An toàn khi label không tồn tại (dummy): ignore error, snapshot vẫn được build
    /// qua ensure_snapshot() trong find_edit_after_label.
    fn prewarm_form_snapshot(&self, form: &Locator, flow_tag: &str) {
        use crate::models::ui_log_info;
        // Dummy find: label "Mã loại hình:" tồn tại ở cả EDA + IDA tab 1
        let _ = form.find_edit_after_label("Mã loại hình:", 0);
        // Patch 37.63.47: Pre-warm scrollbar lookup luôn trong lúc open form.
        // find_all(ScrollBar descendants) mất ~3-4s — dời sang đây để scroll_form_to_top
        // invoice đầu không bị 4s lag. Hoàn toàn trong suốt với user vì open_eda vốn
        // đã chờ form render (~25s), 3s pre-warm scroll là noise.
        self.prewarm_scroll_cache(form, flow_tag);
        ui_log_info(format!("[prewarm/{}] Snapshot + scroll cache đã sẵn sàng", flow_tag));
    }

    /// Patch 37.63.47/48: Pre-warm scrollbar + thumb cache (thread-local HWND-keyed)
    /// để lần scroll đầu tiên của invoice không bị 4s UIA find_all Descendants.
    /// Phase #4: Skip nếu HWND đã cached ở thread-local — invoice sau đến đây
    /// prewarm trả về ngay (0ms).
    fn prewarm_scroll_cache(&self, form: &Locator, flow_tag: &str) {
        use crate::models::ui_log_info;
        use uiautomation::controls::ControlType;
        use uiautomation::types::{TreeScope, UIProperty};
        use uiautomation::variants::Variant;
        use crate::automation::locator::{get_cached_scroll, set_cached_scroll};

        let hwnd = form.native_hwnd().unwrap_or(0);
        // Nếu đã cache ở thread-local → skip (invoice sau trong cùng JOB)
        if hwnd != 0 && get_cached_scroll(hwnd).is_some() {
            ui_log_info(format!(
                "[prewarm_scroll/{}] L2 cache đã HIT (hwnd={:#x}) — skip prewarm", flow_tag, hwnd));
            return;
        }

        let t0 = std::time::Instant::now();
        let scrollbars = form.uia
            .create_property_condition(
                UIProperty::ControlType,
                Variant::from(ControlType::ScrollBar as i32),
                None,
            )
            .ok()
            .and_then(|c| form.form.find_all(TreeScope::Descendants, &c).ok())
            .unwrap_or_default();

        let mut best: Option<uiautomation::UIElement> = None;
        let mut best_h = -1;
        for el in scrollbars {
            if let Ok(r) = el.get_bounding_rectangle() {
                let (w, h) = (r.get_width(), r.get_height());
                if h > w && h > best_h {
                    best_h = h;
                    best = Some(el);
                }
            }
        }

        if let Some(sb) = best {
            let thumb_el = form.uia.create_true_condition().ok()
                .and_then(|c| sb.find_all(TreeScope::Children, &c).ok())
                .unwrap_or_default()
                .into_iter()
                .find(|c| c.get_control_type()
                    .map(|t| (t as i32) != (ControlType::Button as i32)).unwrap_or(false));
            if let Some(t) = thumb_el {
                set_cached_scroll(hwnd, (sb, t));
                ui_log_info(format!(
                    "[prewarm_scroll/{}] Scrollbar + thumb cached vào L2 (hwnd={:#x}) trong {}ms",
                    flow_tag, hwnd, t0.elapsed().as_millis()));
            }
        }
    }

    pub fn open_ida(&self) -> Result<Locator> {
        let __t = std::time::Instant::now();
        let __r = self.open_ida_impl();
        timing::record_step("open_ida", "Form.IDA", StepKind::Full,
            __t.elapsed().as_millis(), __r.is_ok(),
            match &__r { Err(e) => format!("err={}", e), Ok(_) => String::new() }.as_str());
        __r
    }

    fn open_ida_impl(&self) -> Result<Locator> {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        // Patch 37.25: Dùng lại form IDA nếu đã mở sẵn.
        if let Ok(existing) = Locator::attach("Tờ khai nhập khẩu - Import declaration") {
            ui_log_info("[open_ida] Form IDA đã mở sẵn → dùng lại (bỏ qua mở mới)");
            let _ = ensure_window_maximized(&existing);
            // Patch 37.63.45: pre-warm snapshot
            self.prewarm_form_snapshot(&existing, "IDA");
            return Ok(existing);
        }

        // Patch 37.43: Nếu form XUẤT khẩu (EDA) đang mở nhầm → ĐÓNG trước.
        if let Ok(wrong) = Locator::attach("Tờ khai xuất khẩu - Export declaration") {
            ui_log(LogLevel::Warn,
                "[open_ida] ⚠ Form EDA đang mở nhầm → đóng trước khi mở IDA");
            let _ = self.close_form_window(&wrong, "EDA");
            thread::sleep(Duration::from_millis(300)); // Patch 37.63.45: 500→300ms
        }

        ui_log_info("[open_ida] Mở form IDA qua menu");
        let main = Locator::attach_main_only()?;
        main.focus_main()?;
        thread::sleep(Duration::from_millis(80));   // Patch 37.63.45: 150→80ms
        send_key(VK_ESCAPE)?;
        thread::sleep(Duration::from_millis(50));   // Patch 37.63.45: 100→50ms
        send_alt_combo(VK_T)?;
        thread::sleep(Duration::from_millis(200));  // Patch 37.63.45: 400→200ms
        // Patch 37.47: Retry menu item nếu Alt+T miss (focus bị mất do invoice trước)
        let menu_item = "Đăng ký mới tờ khai nhập khẩu (IDA)";
        if let Err(e1) = main.invoke_name(menu_item) {
            ui_log(LogLevel::Warn, format!(
                "[open_ida] Menu lần 1 fail ({}), retry Alt+T", e1));
            let _ = send_key(VK_ESCAPE);
            thread::sleep(Duration::from_millis(200));
            let _ = dialog::handle_all_popups(&self.uia, 2_000);
            main.focus_main()?;
            thread::sleep(Duration::from_millis(150));
            send_alt_combo(VK_T)?;
            thread::sleep(Duration::from_millis(400));
            main.invoke_name(menu_item)?;
        }

        let form = attach_form_with_retry("Tờ khai nhập khẩu - Import declaration")?;
        ensure_window_maximized(&form)?;
        // Patch 37.63.45: pre-warm snapshot
        self.prewarm_form_snapshot(&form, "IDA");
        Ok(form)
    }

    /// Patch 37.43: Đóng form window — click nút "Đóng" + handle popup confirm.
    /// Không throw nếu không đóng được (best-effort — menu mở mới sẽ reopen hoặc fail rõ).
    fn close_form_window(&self, form: &Locator, flow_tag: &str) -> Result<()> {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        ui_log_info(format!("[close_form] Đóng form {}", flow_tag));
        match form.find_button_by_name("Đóng") {
            Ok(btn) => {
                if let Ok(r) = btn.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    mouse_click_abs(cx, cy);
                } else {
                    let _ = Locator::invoke(&btn);
                }
                thread::sleep(Duration::from_millis(500));
                // Confirm popup "Bạn có muốn đóng?" nếu có — rule default ClickYes
                let _ = dialog::handle_all_popups(&self.uia, 3_000);
                ui_log_info(format!("[close_form] Đã đóng form {}", flow_tag));
                Ok(())
            }
            Err(e) => {
                ui_log(LogLevel::Warn,
                    format!("[close_form] Không tìm được nút Đóng của {} ({}) — thử Alt+F4",
                        flow_tag, e));
                // Fallback: Alt+F4 đóng window hiện tại
                let _ = send_alt_combo(VK_F4);
                thread::sleep(Duration::from_millis(500));
                let _ = dialog::handle_all_popups(&self.uia, 2_000);
                Ok(())
            }
        }
    }

    /// Patch 37.41: Hoàn chỉnh process_import theo đúng form layout IDA.
    ///
    /// Thứ tự (Tab TTC → Tab TTC2 → Tab DSH → quay lại TTC → Ghi):
    ///   Tab 1 "Thông tin chung":
    ///     Nhóm 1: Mã loại hình, Mã phân loại HH (F2), Cơ quan HQ, Phân loại CN/TC,
    ///             Mã bộ phận, Mã hiệu phương thức VC
    ///     Nhóm 2: Người xuất khẩu (Tên, Địa chỉ 4 ô, Mã nước)
    ///     Nhóm 3: Vận đơn (Số VĐ dòng 1, Số kiện, Trọng lượng, Mã lưu kho,
    ///             Phương tiện VC ô 2, Ngày hàng đến, Địa điểm dỡ/xếp hàng)
    ///   Tab 2 "Thông tin chung 2":
    ///     Nhóm 4: Hóa đơn thương mại
    ///     Nhóm 5: Tờ khai trị giá (Mã phân loại=7, Chi tiết khai trị giá)
    ///     Nhóm 6: Thông tin vận chuyển (Ngày khởi hành, Địa điểm đích bảo thuế)
    ///     Nhóm 7: Phần ghi chú (Thông tin khác)
    ///   Tab 3 "Danh sách hàng": Import Excel qua F6 (giống XK)
    ///   → quay lại Tab 1 → Ghi → popup chênh lệch chọn No → final action
    pub fn process_import(
        &self,
        form: &Locator,
        data: &AiExtractData,
        xlsx_path: Option<&Path>,
        start_step: EcusStartStep,
        final_action: FinalAction,
        progress: impl Fn(&str, f32),
    ) -> Result<EcusResult> {
        use crate::models::{ui_log, LogLevel};
        let _input_guard = InputBlockGuard::new();

        // Step ordering cho IMPORT (reuse biến flag XK):
        //   VanDon  → skip nhóm 1 (bắt đầu từ Vận đơn trên tab TTC)
        //   HoaDon  → skip nhóm 1+2+3 (nhảy sang tab TTC2 Hóa đơn)
        //   DSH     → skip hết TTC+TTC2, chỉ chạy Import Excel + Ghi
        let skip_to_van_don = matches!(start_step, EcusStartStep::VanDon);
        let skip_to_hoa_don = matches!(start_step, EcusStartStep::HoaDon);
        let skip_to_dsh     = matches!(start_step, EcusStartStep::DanhSachHang);

        // Compute ngay_khoi_hanh (fallback = ngay_hang_den + 3 nếu AI null)
        let _ngay_khoi_hanh: Option<String> = data.ngay_khoi_hanh.clone().or_else(|| {
            data.ngay_hang_den.as_deref().and_then(|d| flight_rules::add_days_ddmmyyyy(d, 3))
        });

        // ═══════════════ TAB 1: Thông tin chung ═══════════════
        // Form IDA mở default ở tab TTC — không cần switch.

        // ── Nhóm 1: Mã loại hình + HQ + Phân loại CN/TC + Mã bộ phận + Phương thức VC ──
        if !skip_to_van_don && !skip_to_hoa_don && !skip_to_dsh {
            let ma_loai_hinh = data.ma_loai_hinh.as_deref().unwrap_or("E11");
            progress(&format!("IDA: Mã loại hình = {}", ma_loai_hinh), 72.0);
            self.set_field(form, "Mã loại hình:", ma_loai_hinh, 0)?;
            self.press_tab()?;

            progress("IDA: Mã phân loại hàng hóa = F", 73.0);
            self.set_field_with_f2(form, "Mã phân loại hàng hóa:", "F")?;

            self.check_stopped()?;

            progress("IDA: Cơ quan Hải quan = 47D3", 74.0);
            if !self.field_has_value(form, "Cơ quan Hải quan:", 0)? {
                self.set_field(form, "Cơ quan Hải quan:", "47D3", 0)?;
                self.press_tab()?;
            }

            // Patch 37.41: Phân loại cá nhân/tổ chức (mặc định "4" theo spec)
            progress("IDA: Phân loại cá nhân/tổ chức = 4", 75.0);
            if let Err(e) = self.set_field(form, "Phân loại cá nhân/tổ chức:", "4", 0) {
                ui_log(LogLevel::Warn, format!("⏭  Skip 'Phân loại cá nhân/tổ chức:': {}", e));
            }

            progress("IDA: Mã bộ phận xử lý tờ khai = 00", 76.0);
            self.set_field(form, "Mã bộ phận xử lý tờ khai:", "00", 0)?;

            progress("IDA: Mã hiệu phương thức vận chuyển = 1", 77.0);
            self.set_field(form, "Mã hiệu phương thức vận chuyển:", "1", 0)?;

            self.check_stopped()?;

            // ── Nhóm 2: Người xuất khẩu (SAMTEC, INC. — US HQ) ──
            progress("IDA: Người xuất khẩu Tên", 78.0);
            self.set_field_in_section(form, "Người xuất khẩu", "Tên:", 0, &data.nguoi_nk_ten)?;

            progress("IDA: Người xuất khẩu Địa chỉ", 79.0);
            // Địa chỉ 4 ô — layout: hàng 1 (ô1|ô2), hàng 2 (ô3|ô4)
            if let Some(a1) = &data.nguoi_nk_diachi_1 {
                self.set_field_in_section(form, "Người xuất khẩu", "Địa chỉ:", 0, a1)?;
            }
            if let Some(a2) = &data.nguoi_nk_diachi_2 {
                self.set_field_in_section(form, "Người xuất khẩu", "Địa chỉ:", 1, a2)?;
            }
            // Patch 37.41: a3+a4 — snapshot locator đôi khi không index-ed nên Tab từ a2 sang.
            if data.nguoi_nk_diachi_3.is_some() || data.nguoi_nk_diachi_4.is_some() {
                self.press_tab()?;
                if let Some(a3) = &data.nguoi_nk_diachi_3 { self.send_text(a3)?; }
                self.press_tab()?;
                if let Some(a4) = &data.nguoi_nk_diachi_4 { self.send_text(a4)?; }
                self.press_tab()?;
            }

            progress(&format!("IDA: Người xuất khẩu Mã nước = {}", data.nguoi_nk_ma_nuoc), 80.0);
            self.set_field_in_section(form, "Người xuất khẩu", "Mã nước:", 0, &data.nguoi_nk_ma_nuoc)?;
            self.press_tab()?; // Tab → tên nước tự fill (U.S.A) ở ô kế bên

            self.check_stopped()?;
        }

        // ── Nhóm 3: Vận đơn ──
        if !skip_to_hoa_don && !skip_to_dsh {
            progress("IDA: Vận đơn — Số vận đơn (dòng 1)", 82.0);

            // Patch 37.43: Label "Số vận đơn:" là label ROW đầu, còn edit nằm trong
            // BẢNG 5 dòng BÊN DƯỚI (layout vertical, không phải label-right-edit).
            // find_edit_after_label (bên phải) fail → dùng find_edit_below_label.
            //
            // Nhập vào dòng 1 của bảng (n=0 = edit đầu tiên theo y tăng dần, x tăng dần
            // → ô Số vận đơn dòng 1, cột 1).
            self.set_field_below_label(form, "Số vận đơn:", &data.so_van_don, 0)?;

            // Số lượng kiện + Tổng trọng lượng (VB6 masked numeric → keyboard typing)
            self.set_field_masked(form, "Số lượng kiện:", &data.so_kien.to_string(), 0)?;
            // Patch 37.49: Tab sang ô đơn vị thứ 2 (bên phải Số lượng kiện) + type "PK" (giống XK)
            self.press_tab()?;
            for ch in "PK".chars() { send_char(ch)?; }
            let gw = flight_rules::format_truncate_1(data.tong_trong_luong_kg);
            self.set_field_masked(form, "Tổng trọng lượng hàng (Gross):", &gw, 0)?;
            // Patch 37.49: Tab sang ô đơn vị thứ 2 (bên phải Gross) + type "KGM" (giống XK)
            self.press_tab()?;
            for ch in "KGM".chars() { send_char(ch)?; }

            // Mã địa điểm lưu kho — AI có thể trả "06DSED1", fallback "47D3RD3"
            let luu_kho = data.dia_diem_luu_kho.as_deref()
                .filter(|s| !s.is_empty()).unwrap_or("47D3RD3");
            self.set_field(form, "Mã địa điểm lưu kho hàng chờ thông quan dự kiến:", luu_kho, 0)?;
            self.press_tab()?;

            // Phương tiện vận chuyển (ô thứ 2, n=1).
            // NHẬP KHẨU: lấy TRỰC TIẾP mã trên Thông báo hàng đến (KHÔNG format `/{DDMMM}`).
            // Rule `{flight_code}/{DDMMM}` (phuong_tien_vc_ida) CHỈ dùng cho XUẤT KHẨU.
            let flight_code = data.phuong_tien_vc.as_deref().unwrap_or("").trim();
            if !flight_code.is_empty() {
                progress(&format!("Phương tiện VC (NK, trực tiếp) = {}", flight_code), 83.0);
                if let Err(e) = self.set_field(form, "Phương tiện vận chuyển:", flight_code, 1) {
                    ui_log(LogLevel::Warn, format!("⏭  Skip 'Phương tiện vận chuyển:': {}", e));
                }
            }

            // Ngày hàng đến (dd/MM/yyyy)
            if let Some(nhd) = &data.ngay_hang_den {
                if let Err(e) = self.set_field(form, "Ngày hàng đến:", nhd, 0) {
                    ui_log(LogLevel::Warn, format!("⏭  Skip 'Ngày hàng đến:': {}", e));
                }
            }

            // Địa điểm dỡ hàng — AI thường trả "VNSGN"
            let do_hang = data.dia_diem_do_hang.as_deref()
                .filter(|s| !s.is_empty()).unwrap_or("VNSGN");
            self.set_field(form, "Địa điểm dỡ hàng:", do_hang, 0)?;
            self.press_tab()?;

            // Địa điểm xếp hàng — AI thường trả "MYJHB" (from AWB route)
            if let Some(xh) = data.dia_diem_xep_hang.as_deref().filter(|s| !s.is_empty()) {
                self.set_field(form, "Địa điểm xếp hàng:", xh, 0)?;
                self.press_tab()?;
            }

            self.check_stopped()?;
        }

        // ═══════════════ TAB 2: Thông tin chung 2 ═══════════════
        if !skip_to_dsh {
            progress("IDA: Chuyển tab Thông tin chung 2", 84.0);
            self.switch_to_tab(form, "Thông tin chung 2")?;
            self.sleep_interruptible(500)?;

            // Patch 37.63.54 (Phase #10): User confirm field "Mã văn bản pháp quy khác"
            // (ở section "Thông tin văn bản và giấy phép" đầu tab TTC2) là dropdown có
            // validation — mặc định cần nhập "MO" + Tab để autocomplete chọn đúng.
            // Field có 5 slot (giống Giấy phép), chỉ nhập slot ĐẦU (n=0).
            progress("IDA: Mã văn bản pháp quy khác = MO", 85.0);
            if let Err(e) = (|| -> Result<()> {
                self.set_field_masked(form, "Mã văn bản pháp quy khác:", "MO", 0)?;
                self.press_tab()?;
                thread::sleep(Duration::from_millis(150));
                Ok(())
            })() {
                ui_log(LogLevel::Warn, format!("⏭  Skip 'Mã văn bản pháp quy khác:': {}", e));
            }

            // ── Nhóm 4: Hóa đơn thương mại ──
            progress("IDA: Hóa đơn thương mại", 86.0);
            // Patch 37.63.50 (Phase #6): User confirm set_dropdown_field không chọn
            // được dropdown này. Lý do: IDA autocomplete match theo TEXT HIỂN THỊ
            // (vd "Hóa đơn thương mại"), không match theo CODE ('A'). Type 'A' →
            // không khớp item nào → VB6 LostFocus clear. Type 'H' → match
            // "Hóa đơn thương mại" → autocomplete select → underlying value 'A'.
            // Flow đúng: focus_click input → type 'H' → Tab trigger commit.
            // set_field_masked đã có focus_click + type keyboard, cần thêm Tab riêng.
            self.set_field_masked(form, "Phân loại hình thức hóa đơn:", "H", 0)?;
            self.press_tab()?;
            thread::sleep(Duration::from_millis(200)); // settle autocomplete commit
            self.set_field(form, "Số hóa đơn:", &data.so_hoa_don, 0)?;

            // Ngày phát hành = ngày hóa đơn (SCI Ship Date, dd/MM/yyyy)
            if let Some(npl) = &data.ngay_hoa_don {
                if let Err(e) = self.set_field(form, "Ngày phát hành:", npl, 0) {
                    ui_log(LogLevel::Warn, format!("⏭  Skip 'Ngày phát hành:': {}", e));
                }
            }

            // Patch 37.63.51 (Phase #7): 3 field dropdown IDA bị ECUS5 validate ô cam
            // (log 16:36 user confirm). Cùng pattern với "Phân loại hình thức hóa đơn":
            // VB6 dropdown có validation, ValuePattern set_value bị clear sau LostFocus.
            // Fix: focus_click + keyboard type code + Tab trigger commit.
            self.set_field_masked(form, "Phương thức thanh toán:", "TTR", 0)?;
            self.press_tab()?;
            thread::sleep(Duration::from_millis(150));

            // Patch 37.63.53 (Phase #9): User confirm "Mã phân loại giá hóa đơn" IDA
            // cũng là dropdown có validation (giống 3 field kia). set_field ValuePattern
            // "A" bị clear sau LostFocus. Fix: keyboard type + Tab.
            self.set_field_masked(form, "Mã phân loại giá hóa đơn:", "A", 0)?;
            self.press_tab()?;
            thread::sleep(Duration::from_millis(150));

            self.set_field_masked(form, "Điều kiện giá hóa đơn:", &data.dieu_kien_gia, 0)?;
            self.press_tab()?;
            thread::sleep(Duration::from_millis(150));

            // Patch 37.46: VB6 masked numeric field → dùng keyboard typing giống XK để tránh ValuePattern false success
            self.set_field_number_masked(form, "Tổng trị giá hóa đơn:", data.tong_tri_gia_hd)?;

            self.set_field_masked(form, "Mã đồng tiền của hóa đơn:", &data.ma_dong_tien_hd, 0)?;
            self.press_tab()?;
            thread::sleep(Duration::from_millis(150));
            // Patch 37.63.52 (Phase #8): Sau khi set Mã đồng tiền IDA, VB6 hiện popup
            // "Bạn có muốn sửa tất cả các nguyên tệ trên dòng hàng của tờ khai theo
            // mã nguyên tệ hóa đơn không?" (Yes/No). User confirm: luôn YES.
            // DEFAULT_RULES đã thêm rule match "muốn sửa tất cả các nguyên tệ" → ClickYes.
            // Patch 37.63.55 (Phase #11): Tăng timeout 2s → 5s. Popup có thể xuất hiện
            // sau 2-3s (VB6 lookup mã nguyên tệ chậm). 2s đôi khi miss → popup chặn
            // field kế tiếp. 5s đủ buffer. Nếu vẫn miss, retry 1 lần sau 500ms sleep.
            let handled = dialog::handle_all_popups(&self.uia, 5_000)
                .map(|v| !v.is_empty()).unwrap_or(false);
            if !handled {
                // Popup có thể trễ hơn — chờ thêm 500ms + retry
                thread::sleep(Duration::from_millis(500));
                let _ = dialog::handle_all_popups(&self.uia, 2_000);
            }

            self.check_stopped()?;

            // ── Nhóm 5: Tờ khai trị giá ──
            progress("IDA: Tờ khai trị giá — Mã phân loại = 7", 90.0);
            self.set_field(form, "Mã phân loại khai trị giá:", "7", 0)?;

            // Chi tiết khai trị giá: "ĐĐBT: 47D3RD3. Mới 100%. Ship from: {ship_from_short}"
            let ship_from = data.ship_from_short.as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("(unknown)");
            let chi_tiet = format!(
                "ĐĐBT: 47D3RD3. Mới 100%. Ship from: {}",
                ship_from
            );
            progress("IDA: Chi tiết khai trị giá", 91.0);
            if let Err(e) = self.set_field(form, "Chi tiết khai trị giá:", &chi_tiet, 0) {
                ui_log(LogLevel::Warn, format!("⏭  Skip 'Chi tiết khai trị giá:': {}", e));
            }

            // ── Nhóm 6: Thông tin vận chuyển (scroll xuống) ──
            progress("IDA: Thông tin vận chuyển", 92.0);

            // Patch 37.56: NK flow (user confirm 22/12 19:03):
            //  - Trước đây dùng `ngay_khoi_hanh` (=hang_den + 3) cho "Ngày khởi hành vận chuyển"
            //    → sai. NK phải dùng ngày hàng đến trực tiếp.
            //  - Thiếu HOÀN TOÀN field "Ngày dự kiến đến" (ô CAM thứ 2 trong popup lỗi).
            //  - Popup "Bạn không thể ghi dữ liệu. Do đang có 2 ô dữ liệu nhập liệu chưa đúng
            //    quy định" = 2 field này rỗng (ảnh 1 user gửi).
            //
            // Mirror strategy của process_export: typo variant → fuzzy → geometry fallback,
            // dùng set_field_masked (keyboard, tránh VB6 ValuePattern false success trên date).
            let ngay_hd = data.ngay_hang_den.as_deref().unwrap_or("");

            // Field 1: "Ngày khởi hành vận chuyển:" = ngày hàng đến
            // VB6 TYPO: Name thực là "Ngày khời hành vận chuyển:" (ờ không phải ở) — giống process_export patch 37.5
            if !ngay_hd.is_empty() {
                let mut nkh_done = false;
                for variant in ["Ngày khời hành vận chuyển:", "Ngày khởi hành vận chuyển:"] {
                    if self.set_field_masked(form, variant, ngay_hd, 0).is_ok() {
                        ui_log(LogLevel::Success, format!(
                            "[IDA/Vận chuyển] Ngày KH VC = '{}' set qua exact '{}'", ngay_hd, variant));
                        nkh_done = true;
                        break;
                    }
                }
                if !nkh_done {
                    // Fuzzy: bỏ "khời/khởi" để match cả 2 cách viết
                    if self.set_field_masked_fuzzy(form, "hành vận chuyển", ngay_hd, 0).is_ok() {
                        ui_log(LogLevel::Success, format!(
                            "[IDA/Vận chuyển] Ngày KH VC = '{}' set qua fuzzy 'hành vận chuyển'", ngay_hd));
                        nkh_done = true;
                    }
                }
                if !nkh_done {
                    ui_log(LogLevel::Warn,
                        "⏭  Skip 'Ngày khởi hành vận chuyển:' (IDA) — tất cả variant fail".to_string());
                }
            } else {
                ui_log(LogLevel::Warn,
                    "⏭  Skip 'Ngày khởi hành vận chuyển:' (IDA) — data.ngay_hang_den rỗng".to_string());
            }

            // Field 2 (code): "Địa điểm đích cho vận chuyển bảo thuế:" = "47D3RD3"
            let diadiem_set = self.set_field(form,
                "Địa điểm đích cho vận chuyển bảo thuế:", "47D3RD3", 0).is_ok()
                || self.set_field_fuzzy(form,
                    "Địa điểm đích cho vận chuyển bảo thuế", "47D3RD3", 0).is_ok();
            if !diadiem_set {
                ui_log(LogLevel::Warn, "⏭  Skip 'Địa điểm đích...' (IDA)".to_string());
            }

            // Field 3 (date): "Ngày dự kiến đến" = ngày hàng đến
            // Layout: [code 47D3RD3] [mô tả auto CCHQ LONG THANH NV3] [... button] [date edit "/ /"]
            // Date edit nằm ở n=2 (sau code + desc) hoặc n=3 (nếu có button). Thử cả 2, fallback n=1.
            // Mirror process_export patch 37.3.
            if !ngay_hd.is_empty() && diadiem_set {
                let mut date_set = false;
                for n in [2usize, 3, 1] {
                    if self.set_field_masked_fuzzy(form,
                        "Địa điểm đích cho vận chuyển bảo thuế", ngay_hd, n).is_ok()
                    {
                        ui_log(LogLevel::Success, format!(
                            "[IDA/Vận chuyển] Ngày dự kiến đến = '{}' set ở n={}", ngay_hd, n));
                        date_set = true;
                        break;
                    }
                }
                if !date_set {
                    ui_log(LogLevel::Warn,
                        "⏭  Skip 'Ngày dự kiến đến' (IDA) — locate fail (n=1,2,3 đều fail)".to_string());
                }
            }

            // ── Nhóm 7: Phần ghi chú (Thông tin khác) ──
            progress("IDA: Phần ghi chú", 93.0);
            let ghi_chu = "Giao hàng tại nhà xưởng số 72 của cty Samtec Việt Nam";
            if let Err(e) = self.set_field(form, "Phần ghi chú:", ghi_chu, 0) {
                ui_log(LogLevel::Warn, format!("⏭  Skip 'Phần ghi chú:': {}", e));
            }

            self.check_stopped()?;
        }

        // ═══════════════ TAB 3: Danh sách hàng ═══════════════
        // Patch 37.63.45: Trước đây khi xlsx_path=None thì SILENT SKIP → tờ khai NK trống
        // hàng (BUG C). Giờ: worker.rs đã fail-fast nếu thiếu xlsx. Nhưng vẫn giữ Option
        // check ở đây (phòng path qua start_step custom). Log Warn rõ ràng nếu skip.
        if let Some(xlsx) = xlsx_path {
            progress("IDA: Chuyển tab Danh sách hàng — Import Excel", 94.0);
            self.switch_to_tab(form, "Danh sách hàng")?;
            self.sleep_interruptible(500)?;
            self.import_hang_from_excel(form, xlsx)?;

            // Quay lại Tab 1 trước khi Ghi
            progress("IDA: Quay lại Thông tin chung", 97.0);
            self.switch_to_tab(form, "Thông tin chung")?;
            self.sleep_interruptible(300)?;
        } else {
            ui_log(LogLevel::Warn,
                "⚠ [IDA] xlsx_path=None → BỎ QUA tab 'Danh sách hàng'. Tờ khai NK sẽ KHÔNG có dòng hàng nào. \
                 Nguyên nhân thường gặp: folder NK thiếu file 'HANG NHAP_<Mã loại hình>_*.xlsx'. \
                 Kiểm tra lại file upload + retry.".to_string());
        }

        self.check_stopped()?;

        // ═══════════════ Ghi ═══════════════
        progress("IDA: Click Ghi", 98.0);
        let t_ghi_find = std::time::Instant::now();
        let btn_ghi = form.find_button_by_name("Ghi")?;
        timing::record_step("click_ghi", "Button.Ghi", StepKind::Find,
            t_ghi_find.elapsed().as_millis(), true, "");
        let t_ghi_act = std::time::Instant::now();
        if let Ok(r) = btn_ghi.get_bounding_rectangle() {
            let cx = (r.get_left() + r.get_right()) / 2;
            let cy = (r.get_top() + r.get_bottom()) / 2;
            mouse_click_abs(cx, cy);
        } else {
            let _ = Locator::invoke(&btn_ghi);
        }
        timing::record_step("click_ghi", "Button.Ghi", StepKind::Action,
            t_ghi_act.elapsed().as_millis(), true, "mouse_click");
        // Patch 37.63.46: sleep 2000→400ms. handle_post_action_popup bên dưới đã poll
        // 100ms (xem wait_and_click_ok_popup) — sleep cứng 2s trước nó là dead wait.
        // 400ms đủ để VB6 bắt đầu validate + show popup.
        self.sleep_interruptible(400)?;
        // Patch 37.45: v268 popup "Đã ghi xong" có nút OK → click OK; v264 giữ handle_all_popups.
        let t_popup = std::time::Instant::now();
        let popups = self.handle_post_action_popup(30_000)?;
        timing::record_step("handle_post_action_popup", "Dialog.DaGhi", StepKind::Wait,
            t_popup.elapsed().as_millis(), true,
            &format!("handled={}", popups.len()));

        // Phase #11: In TK + CẮT file tờ khai về folder invoice, TRƯỚC khi TK Mới.
        let tokhai_file = self.print_and_collect_tokhai(form, xlsx_path, FlowType::Import);

        // Phase #27/#28: đọc STT tờ khai NK sau In TK. QUAN TRỌNG: snapshot UIA được cache
        // lúc ĐIỀN form (STT còn rỗng) → read qua edits_with_rects trả element/giá trị CŨ.
        // Phải invalidate_cache để quét LẠI element refs + giá trị hiện tại (ô STT lúc này
        // đã có số, l=796..891 cạnh label "STT:"). Retry vài nhịp phòng cấp số trễ.
        form.invalidate_cache();
        let so_to_khai = self.read_so_to_khai_retry(form, 6, 500);
        if let Some(ref s) = so_to_khai {
            ui_log(LogLevel::Success, format!("[import] STT tờ khai = {}", s));
        } else {
            use crate::models::ui_log_info;
            ui_log_info("[import] Chưa đọc được STT tờ khai NK sau In TK (đã invalidate + retry)");
        }

        progress("Hoàn tất — thực hiện hành động cuối", 99.0);
        let _ = self.execute_final_action(form, final_action, FlowType::Import);

        Ok(EcusResult {
            popups_handled: popups,
            saved_ok: true,
            so_to_khai,
            tokhai_file,
        })
    }

    pub fn process_export(
        &self,
        form: &Locator,
        data: &AiExtractData,
        xlsx_path: &Path,
        start_step: EcusStartStep,
        final_action: FinalAction,
        progress: impl Fn(&str, f32),
    ) -> Result<EcusResult> {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        // Patch 37.10: Block user keyboard+mouse khi đang thao tác.
        let _input_guard = InputBlockGuard::new();

        let carrier = Carrier::from_str(&data.carrier);

        // Patch 37.62: Tất cả date field của EXPORT dùng ngay_hoa_don (shipment_date
        // từ JSON invoice) thay vì today. Fallback today nếu JSON không có ngay_hoa_don.
        let shipment_date: String = data.ngay_hoa_don.as_ref()
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_else(flight_rules::today_ddmmyyyy);
        ui_log_info(format!("[export] shipment_date (từ JSON ngay_hoa_don) = '{}'", shipment_date));

        // Step ordering cho Export: Full → VanDon → HoaDon → VanChuyen → DanhSachHang → Ghi
        let skip_to_van_don = matches!(start_step, EcusStartStep::VanDon);
        let skip_to_hoa_don = matches!(start_step, EcusStartStep::HoaDon);
        let skip_to_van_chuyen = matches!(start_step, EcusStartStep::VanChuyen);
        let skip_to_dsh = matches!(start_step, EcusStartStep::DanhSachHang);

        // ── Nhóm 1: Mã loại hình + Hải quan + Người NK (skip nếu start >= VanDon) ──
        if !skip_to_van_don && !skip_to_hoa_don && !skip_to_van_chuyen && !skip_to_dsh {
            // Patch 37.26: Bỏ scroll phòng vệ ở đây (dư) — invoice đầu mở form đã ở
            // đỉnh; invoice sau đã được NewDeclaration (TK Mới) scroll lên trước đó.
            progress("Mã loại hình = E42", 72.0);
            self.set_field(form, "Mã loại hình:", "E42", 0)?;
            self.press_tab()?;

            progress("Mã phân loại hàng hóa = F", 73.0);
            self.set_field_with_f2(form, "Mã phân loại hàng hóa:", "F")?;

            progress("Cơ quan Hải quan = 47D3", 74.0);
            if !self.field_has_value(form, "Cơ quan Hải quan:", 0)? {
                self.set_field(form, "Cơ quan Hải quan:", "47D3", 0)?;
                self.press_tab()?;
            }

            progress("Mã bộ phận xử lý tờ khai = 00", 75.0);
            self.set_field(form, "Mã bộ phận xử lý tờ khai:", "00", 0)?;

            progress("Mã hiệu phương thức vận chuyển = 1", 76.0);
            self.set_field(form, "Mã hiệu phương thức vận chuyển:", "1", 0)?;

            // Patch 37.62: Bỏ nhập 'Ngày khai báo (dự kiến)' theo yêu cầu user.
            // ECUS5 tự fill mặc định hôm nay — không cần tool set.

            self.check_stopped()?;

            progress("Người nhập khẩu", 78.0);
            self.set_field_in_section(form, "Người nhập khẩu", "Tên:", 0, &data.nguoi_nk_ten)?;
            if let Some(a1) = &data.nguoi_nk_diachi_1 {
                self.set_field_in_section(form, "Người nhập khẩu", "Địa chỉ:", 0, a1)?;
            }
            if let Some(a2) = &data.nguoi_nk_diachi_2 {
                self.set_field_in_section(form, "Người nhập khẩu", "Địa chỉ:", 1, a2)?;
            }
            // Patch 35: Địa chỉ dòng 2 (a3=city/state, a4=country) — Tab từ a2 sang.
            if data.nguoi_nk_diachi_3.is_some() || data.nguoi_nk_diachi_4.is_some() {
                self.press_tab()?;
                if let Some(a3) = &data.nguoi_nk_diachi_3 {
                    for ch in a3.chars() { send_char(ch)?; }
                }
                self.press_tab()?;
                if let Some(a4) = &data.nguoi_nk_diachi_4 {
                    for ch in a4.chars() { send_char(ch)?; }
                }
                self.press_tab()?;
            }
            self.set_field_in_section(form, "Người nhập khẩu", "Mã nước:", 0, &data.nguoi_nk_ma_nuoc)?;
            self.press_tab()?;

            self.check_stopped()?;
        } // end nhóm 1

        // ── Nhóm 2: Vận đơn (skip nếu start >= HoaDon) ──
        if !skip_to_hoa_don && !skip_to_van_chuyen && !skip_to_dsh {
        progress("Vận đơn", 82.0);
        self.set_field(form, "Số vận đơn:", &data.so_van_don, 0)?;
        // Số lượng kiện + Tổng trọng lượng là VB6 masked numeric → keyboard
        self.set_field_masked(form, "Số lượng kiện:", &data.so_kien.to_string(), 0)?;
        // Patch 35: Tab sang ô PK (unit dropdown) + type "PK"
        self.press_tab()?;
        for ch in "PK".chars() { send_char(ch)?; }
        let gw = flight_rules::format_truncate_1(data.tong_trong_luong_kg);
        self.set_field_masked(form, "Tổng trọng lượng hàng (Gross):", &gw, 0)?;
        // Patch 35: Tab sang ô KGM (unit dropdown) + type "KGM"
        self.press_tab()?;
        for ch in "KGM".chars() { send_char(ch)?; }
        self.set_field(form, "Mã địa điểm lưu kho hàng chờ thông quan dự kiến:", "47D3RD3", 0)?;
        self.press_tab()?;
        self.set_field(form, "Địa điểm nhận hàng cuối cùng:", "CAZZZ", 0)?;
        self.press_tab()?;
        self.set_field(form, "Địa điểm xếp hàng:", "VNSGN", 0)?;
        self.press_tab()?;

        if let Some(flight) = flight_rules::flight_code_today(carrier) {
            if let Err(e) = self.set_field(form, "Phương tiện vận chuyển:", &flight, 1) {
                ui_log(LogLevel::Warn, format!("⏭  Skip 'Phương tiện vận chuyển:': {}", e));
            }
        }

        // Patch 37.62.1: REVERT 'Ngày hàng đi dự kiến' về today — ECUS validate
        // "ko thể sau ngày hiện tại", shipment_date có thể trong tương lai → fail.
        // Các date khác (Ngày phát hành, Ngày khời hành vận chuyển, Ngày dự kiến đến)
        // vẫn dùng shipment_date như user yêu cầu.
        if let Err(e) = self.set_field(form, "Ngày hàng đi dự kiến:", &flight_rules::today_ddmmyyyy(), 0) {
            ui_log(LogLevel::Warn, format!("⏭  Skip 'Ngày hàng đi dự kiến:': {}", e));
        }

        let ky_hieu = flight_rules::ky_hieu_so_hieu(
            &data.ship_to_company,
            data.tong_trong_luong_kg,
            data.freight,
            &data.ma_dong_tien_hd,
        );
        self.set_field(form, "Ký hiệu và số hiệu:", &ky_hieu, 0)?;

            self.check_stopped()?;
        } // end nhóm 2 (Vận đơn)

        // ── Nhóm 3: Hóa đơn (skip nếu start >= VanChuyen) ──
        if !skip_to_van_chuyen && !skip_to_dsh {
        progress("Hóa đơn", 86.0);
        // Patch 35: combobox + numeric masked → keyboard
        self.set_field_masked(form, "Phân loại hình thức hóa đơn:", "A", 0)?;
        self.set_field(form, "Số hóa đơn:", &data.so_hoa_don, 0)?;
        // Patch 37.62: dùng shipment_date (từ JSON) thay today
        self.set_field_masked(form, "Ngày phát hành:", &shipment_date, 0)?;
        self.set_field(form, "Phương thức thanh toán:", "TTR", 0)?;
        self.set_field(form, "Mã phân loại giá hóa đơn:", "A", 0)?;
        self.set_field(form, "Điều kiện giá hóa đơn:", &data.dieu_kien_gia, 0)?;
        self.set_field_number_masked(form, "Tổng trị giá hóa đơn:", data.tong_tri_gia_hd)?;
        self.set_field(form, "Mã đồng tiền của hóa đơn:", &data.ma_dong_tien_hd, 0)?;
        self.set_field_number_masked(form, "Trị giá tính thuế:", data.tri_gia_tinh_thue)?;
        // Patch 37.14: Mã đồng tiền trị giá tính thuế — dropdown click
        self.set_dropdown_field(form, "Mã đồng tiền trị giá tính thuế:", &data.ma_dong_tien_ttt)?;

            self.check_stopped()?;
        } // end nhóm 3 (Hóa đơn)

        // ── Nhóm 4: Vận chuyển (skip nếu start == DanhSachHang) ──
        if !skip_to_dsh {
        progress("Scroll xuống cuối form", 89.0);
        form.invalidate_cache();
        self.scroll_form_to_bottom(form);
        thread::sleep(Duration::from_millis(500));

        progress("Thông tin vận chuyển", 90.0);
        // Patch 37.62: dùng shipment_date (từ JSON) thay today cho "Ngày khời hành
        // vận chuyển" và "Ngày dự kiến đến" (ô thứ 3 "Địa điểm đích...").
        let today = shipment_date.clone();

        // Patch 37.5: ECUS5 VB6 label TYPO — Name thực trong UIA là
        // "Ngày khời hành vận chuyển:" (có dấu huyền 'ờ'), KHÔNG phải "khởi" (dấu hỏi 'ở').
        // Developer ECUS gõ sai chính tả tiếng Việt. User xác nhận qua Accessibility Insights.
        //
        // Strategy: thử label typo trước (đúng với build hiện tại), rồi thử đúng chính tả
        // (phòng khi Thái Sơn fix), cuối cùng fuzzy với substring an toàn "hành vận chuyển"
        // (bỏ phần "khời/khởi" dễ typo).
        let mut ngay_kh_done = false;
        for attempt in 0..3 {
            // Thứ tự thử: typo exact → đúng exact → fuzzy an toàn
            let variants = [
                "Ngày khời hành vận chuyển:",      // typo thật (ECUS5 2018)
                "Ngày khởi hành vận chuyển:",      // đúng chính tả (future-proof)
            ];
            let mut done = false;
            for v in variants {
                if self.set_field_masked(form, v, &today, 0).is_ok() {
                    ui_log(LogLevel::Success,
                        format!("[Vận chuyển] Ngày KH VC set qua exact '{}'", v));
                    done = true;
                    break;
                }
            }
            if !done {
                // Fuzzy: substring không chứa "khời/khởi" → match cả 2 cách viết
                if self.set_field_masked_fuzzy(form, "hành vận chuyển", &today, 0).is_ok() {
                    ui_log(LogLevel::Success,
                        "[Vận chuyển] Ngày KH VC set qua fuzzy 'hành vận chuyển'".to_string());
                    done = true;
                }
            }
            if done {
                ngay_kh_done = true;
                break;
            }
            self.scroll_form_to_bottom(form);
            thread::sleep(Duration::from_millis(400));
            ui_log(LogLevel::Warn, format!("[Vận chuyển] Retry {}/3 cho Ngày KH VC", attempt + 1));
        }
        if !ngay_kh_done {
            // Patch 37.4: Geometry fallback — dùng section header "Thông tin vận chuyển"
            // làm anchor, tìm Edit đầu tiên ngay dưới section header (trong 80px).
            // "Ngày khởi hành vận chuyển:" thường là field đầu tiên của section.
            if let Ok(sec) = form.find_by_name_exact("Thông tin vận chuyển") {
                if let Ok(sr) = get_rect(&sec) {
                    if let Ok(edits) = form.all_edits() {
                        for e in edits {
                            if let Ok(er) = get_rect(&e) {
                                let y_gap = er.y - (sr.y + sr.h);
                                if y_gap > 0 && y_gap < 80 {
                                    let _ = e.set_focus();
                                    thread::sleep(Duration::from_millis(120));
                                    let _ = send_ctrl_a();
                                    let _ = send_key(VK_DELETE);
                                    for ch in today.chars() { let _ = send_char(ch); }
                                    thread::sleep(Duration::from_millis(80));
                                    ui_log(LogLevel::Success,
                                        format!("[Vận chuyển] Ngày KH VC set qua geometry (y_gap={})", y_gap));
                                    ngay_kh_done = true;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            if !ngay_kh_done {
                // Dump labels chứa "khởi hành" để user biết UIA tree thực sự có gì
                ui_log(LogLevel::Warn, "⏭  Skip 'Ngày khởi hành vận chuyển:' — dump UIA labels để debug:".to_string());
                self.dump_labels_containing(form, "khởi hành");
            }
        }

        // Patch 37.3: Địa điểm đích + Ngày dự kiến đến — thử set code + locate date edit.
        //
        // Layout: [code] [mô tả auto-fill] [... button] [date edit "/ /"]
        // Patch 36 Tab-based fail vì ValuePattern không set keyboard focus.
        // Patch 37.3: sau set code, thử find_edit_after_label n=1,2,3 để locate date.
        // Nếu tất cả fail → skip, user fill tay.
        if let Some(dc) = flight_rules::delivery_code(carrier) {
            // Set code địa điểm (exact rồi fuzzy)
            let code_set = self.set_field(form,
                "Địa điểm đích cho vận chuyển bảo thuế:", dc, 0).is_ok()
                || self.set_field_fuzzy(form,
                    "Địa điểm đích cho vận chuyển bảo thuế", dc, 0).is_ok();
            if !code_set {
                ui_log(LogLevel::Warn, "⏭  Skip 'Địa điểm đích...'".to_string());
            } else {
                // Thử tìm date edit — n=1 (desc auto), n=2 hoặc n=3 (date)
                let mut date_set = false;
                for n in [2usize, 3, 1] {
                    // Thử set_field_masked với n (dùng keyboard)
                    if self.set_field_masked_fuzzy(form,
                        "Địa điểm đích cho vận chuyển bảo thuế", &today, n).is_ok()
                    {
                        // Verify không phải description edit (dài quá mức date)
                        ui_log_info(format!("[Vận chuyển] Thử set Ngày dự kiến đến ở n={}", n));
                        date_set = true;
                        break;
                    }
                }
                if !date_set {
                    ui_log(LogLevel::Warn,
                        "⏭  Skip 'Ngày dự kiến đến' — locate fail, user fill tay".to_string());
                }
            }
        }

        progress("Thông tin khác", 92.0);
        // Patch 35: Phần ghi chú có thể là field dài, dùng keyboard
        if let Err(e) = self.set_field_masked(form, "Phần ghi chú:",
            "Giao hàng từ nhà xưởng 72 của công ty Samtec VN", 0)
        {
            ui_log(LogLevel::Warn, format!("⏭  Skip 'Phần ghi chú:': {}", e));
        }

            self.check_stopped()?;
        } // end nhóm 4 (Vận chuyển)

        // ── Nhóm 5: Danh sách hàng (luôn chạy) ──
        progress("Chuyển tab Danh sách hàng", 93.0);
        self.switch_to_tab(form, "Danh sách hàng")?;
        thread::sleep(Duration::from_millis(800));

        progress("Import hàng từ Excel", 94.0);
        self.import_hang_from_excel(form, xlsx_path)?;

        self.switch_to_tab(form, "Thông tin chung")?;
        thread::sleep(Duration::from_millis(400));

        self.check_stopped()?;

        progress("Click Ghi", 98.0);
        // Patch 37.14: Mouse click Ghi thay vì UIA Invoke.
        // UIA Invoke block 60s vì Ghi mở modal popup (giống btn import).
        ui_log_info("[export] Click Ghi trên form chính (mouse click)");
        let t_ghi_find = std::time::Instant::now();
        let btn_ghi = form.find_button_by_name("Ghi")?;
        timing::record_step("click_ghi", "Button.Ghi", StepKind::Find,
            t_ghi_find.elapsed().as_millis(), true, "");
        let t_ghi_act = std::time::Instant::now();
        if let Ok(r) = btn_ghi.get_bounding_rectangle() {
            let cx = (r.get_left() + r.get_right()) / 2;
            let cy = (r.get_top() + r.get_bottom()) / 2;
            mouse_click_abs(cx, cy);
        } else {
            // Fallback: Invoke (sẽ block nhưng vẫn hoạt động)
            let _ = Locator::invoke(&btn_ghi);
        }
        timing::record_step("click_ghi", "Button.Ghi", StepKind::Action,
            t_ghi_act.elapsed().as_millis(), true, "mouse_click");
        // Patch 37.63.46: sleep 2000→400ms (xem comment ở process_import L620)
        self.sleep_interruptible(400)?;
        // Patch 37.45: v268 popup "Đã ghi xong" có nút OK → cần click OK; v264 giữ nguyên.
        let t_popup = std::time::Instant::now();
        let popups = self.handle_post_action_popup(30_000)?;
        timing::record_step("handle_post_action_popup", "Dialog.DaGhi", StepKind::Wait,
            t_popup.elapsed().as_millis(), true,
            &format!("handled={}", popups.len()));

        // Phase #11: In TK + CẮT file export về folder invoice, TRƯỚC scroll+STT+TK Mới.
        let tokhai_file = self.print_and_collect_tokhai(form, Some(xlsx_path), FlowType::Export);

        // Patch 37.62: Đọc STT sau Click Ghi thành công, TRƯỚC final_action.
        self.scroll_form_to_top(form);
        thread::sleep(Duration::from_millis(300));
        let so_to_khai = self.read_so_to_khai(form);
        if let Some(ref s) = so_to_khai {
            ui_log(LogLevel::Success, format!("[export] STT tờ khai = {}", s));
        }

        // Patch 37.18: Thực thi final action (đóng form / TK Mới / chuyển flow)
        progress("Hoàn tất — thực hiện hành động cuối", 99.0);
        let _ = self.execute_final_action(form, final_action, FlowType::Export);

        Ok(EcusResult {
            popups_handled: popups,
            saved_ok: true,
            so_to_khai,
            tokhai_file,
        })
    }

    /// Phase #11: Sau khi Ghi + OK popup, TRƯỚC khi bấm "TK Mới":
    ///   1. Click "In TK" → ECUS export file Excel vào Tempts + auto-mở bằng
    ///      app liên kết (.xls/.xlsx → LibreOffice/WPS/Excel).
    ///   2. Chờ 10s cho cửa sổ Excel mở lên.
    ///   3. Đóng cửa sổ Excel/WPS/LibreOffice (WM_CLOSE qua HWND title "ToKhaiHQ7").
    ///   4. Tìm file ToKhaiHQ7N_.xls(x) (NK) / ToKhaiHQ7X_.xls(x) (XK) trong Tempts.
    ///   5. CẮT (move) file về folder invoice (= parent của xlsx_path). BẮT BUỘC move
    ///      (không copy) vì tên file KHÔNG đổi → TK kế sẽ ghi đè lên file cũ.
    /// Trả về path đích nếu OK, None nếu bất kỳ bước nào fail. Mọi fail đều NON-FATAL:
    /// log warn + return None, KHÔNG chặn luồng TK Mới.
    fn print_and_collect_tokhai(
        &self,
        form: &Locator,
        xlsx_path: Option<&Path>,
        flow: FlowType,
    ) -> Option<String> {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        use std::path::PathBuf;

        // Phase #12: Folder export tờ khai của ECUS5 — per-máy, user cấu hình ở WORKER
        // (nút "Cấu hình file Tờ khai"). Fallback DEFAULT nếu chưa đặt.
        let export_dir_str = crate::config::tokhai_export_dir();
        let export_dir = Path::new(&export_dir_str);
        // Prefix + ĐUÔI file cần lấy theo flow:
        //  - NHẬP (IDA): In TK ra 2 file ToKhaiHQ7N_ → lấy .xlsx (bản xác nhận nội dung),
        //    bỏ .xls (97-2003 = kết quả phân luồng).
        //  - XUẤT (EDA): In TK ra DUY NHẤT 1 file ToKhaiHQ7X_.xls (97-2003 = bản xác nhận
        //    nội dung tờ khai xuất) → lấy chính .xls đó.
        let (prefix, want_ext) = match flow {
            FlowType::Import => ("ToKhaiHQ7N_", ".xlsx"),
            FlowType::Export => ("ToKhaiHQ7X_", ".xls"),
        };

        // dest folder = folder của invoice (parent của HANG NHAP/XUAT.xlsx).
        let dest_dir: PathBuf = match xlsx_path.and_then(|p| p.parent()) {
            Some(d) => d.to_path_buf(),
            None => {
                ui_log(LogLevel::Warn,
                    "[InTK] Không xác định được folder invoice (xlsx_path=None) → bỏ qua In TK");
                return None;
            }
        };

        // ── 1. Click "In TK" ──
        ui_log_info("[InTK] Click nút 'In TK'");
        let clicked = match form.find_button_by_name("In TK") {
            Ok(btn) => {
                if let Ok(r) = btn.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    mouse_click_abs(cx, cy);
                    true
                } else {
                    Locator::invoke(&btn).is_ok()
                }
            }
            Err(_) => {
                // Fallback: AccessKey Alt+I.
                ui_log(LogLevel::Warn, "[InTK] Không tìm nút 'In TK' bằng name → fallback Alt+I");
                send_alt_combo(VK_I).is_ok()
            }
        };
        if !clicked {
            ui_log(LogLevel::Warn, "[InTK] Click 'In TK' fail → bỏ qua, vẫn tiếp tục TK Mới");
            return None;
        }

        // ECUS có thể hiện popup "Chọn mẫu in"/xác nhận trước khi export → handle OK/Yes.
        let _ = dialog::handle_all_popups(&self.uia, 1_500);

        // ── 2. Chờ ~5s cho Excel/LibreOffice mở file (quan sát thực tế ~4s là đã hiện).
        ui_log_info("[InTK] Chờ 5s cho cửa sổ Excel/LibreOffice mở file export...");
        let _ = self.sleep_interruptible(5_000);

        // ── 3. Đóng TẤT CẢ cửa sổ Excel/WPS/LibreOffice (title chứa "ToKhaiHQ7") ──
        // In TK ra 2 file (.xls phân luồng + .xlsx bản xác nhận) → có thể mở 2 cửa sổ.
        // PHẢI đóng hết trước khi copy/xóa (viewer giữ lock file).
        let mut closed = 0;
        for _ in 0..6 {
            match find_window_title_contains("ToKhaiHQ7") {
                Some(hwnd) => {
                    ui_log_info(format!("[InTK] Đóng cửa sổ Excel (hwnd={:#x})", hwnd));
                    close_window_by_hwnd(hwnd);
                    closed += 1;
                    thread::sleep(Duration::from_millis(1200));
                }
                None => break,
            }
        }
        if closed == 0 {
            ui_log(LogLevel::Warn,
                "[InTK] Không tìm cửa sổ Excel 'ToKhaiHQ7' (có thể chưa mở hoặc đã đóng)");
        }
        // Chờ thêm 1s cho OS nhả file lock sau khi viewer đóng.
        thread::sleep(Duration::from_millis(1000));

        // ── 4. Tìm file đúng đuôi theo flow (NHẬP: .xlsx / XUẤT: .xls).
        let src = match find_tokhai_file(export_dir, prefix, want_ext) {
            Some(p) => p,
            None => {
                ui_log(LogLevel::Warn, format!(
                    "[InTK] Không tìm thấy file '{}*{}' trong {}", prefix, want_ext, export_dir_str));
                // Vẫn dọn temp phòng còn file rác.
                let _ = delete_tokhai_temp_files(export_dir, prefix);
                return None;
            }
        };
        let file_name = src.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("{}.xlsx", prefix));

        // ── 5. COPY .xlsx về folder invoice, rồi XÓA CẢ 2 file (.xls + .xlsx) trong temp.
        // Xóa cả 2 vì mỗi lần In TK đều ra file TÊN GIỐNG NHAU → tránh nhầm lần sau.
        let dest = dest_dir.join(&file_name);
        let result = match std::fs::copy(&src, &dest) {
            Ok(_) => {
                ui_log(LogLevel::Success, format!(
                    "[InTK] Đã lưu file tờ khai (.xlsx) → {}", dest.display()));
                Some(dest.to_string_lossy().to_string())
            }
            Err(e) => {
                ui_log(LogLevel::Warn, format!(
                    "[InTK] Copy file tờ khai fail: {} → bỏ qua", e));
                None
            }
        };
        // Dọn temp: xóa mọi file prefix* (.xls + .xlsx) trong export_dir.
        let n_del = delete_tokhai_temp_files(export_dir, prefix);
        ui_log_info(format!("[InTK] Đã xóa {} file '{}*' trong temp", n_del, prefix));
        result
    }

    /// Patch 37.18: Thực thi hành động cuối cùng sau khi tạo tờ khai xong.
    ///   - CloseForm       → click nút "Đóng" ở main form → về list tờ khai / màn hình chính
    ///   - NewDeclaration  → click nút "TK Mới" → chờ 3s → verify Mã loại hình trống
    ///   - SwitchFlow(new) → đóng form hiện tại + mở form flow mới (menu Tờ khai hải quan → Đăng ký mới...)
    fn execute_final_action(
        &self,
        form: &Locator,
        action: FinalAction,
        current_flow: FlowType,
    ) -> Result<()> {
        let __t = std::time::Instant::now();
        let action_tag = match action {
            FinalAction::CloseForm => "CloseForm",
            FinalAction::NewDeclaration => "NewDeclaration",
            FinalAction::SwitchFlow(_) => "SwitchFlow",
        };
        let __r = self.execute_final_action_impl(form, action, current_flow);
        timing::record_step("execute_final_action", action_tag, StepKind::Full,
            __t.elapsed().as_millis(), __r.is_ok(),
            match &__r { Err(e) => format!("err={}", e), Ok(_) => String::new() }.as_str());
        __r
    }

    fn execute_final_action_impl(
        &self,
        form: &Locator,
        action: FinalAction,
        current_flow: FlowType,
    ) -> Result<()> {
        use crate::models::{ui_log, ui_log_info, LogLevel};

        match action {
            FinalAction::CloseForm => {
                ui_log_info("[final] CloseForm — click 'Đóng' trên form chính");
                if let Ok(btn) = form.find_button_by_name("Đóng") {
                    if let Ok(r) = btn.get_bounding_rectangle() {
                        let cx = (r.get_left() + r.get_right()) / 2;
                        let cy = (r.get_top() + r.get_bottom()) / 2;
                        mouse_click_abs(cx, cy);
                        thread::sleep(Duration::from_millis(500));
                        // Handle popup confirm "Bạn có muốn đóng?" nếu có
                        let _ = dialog::handle_all_popups(&self.uia, 2_000)?;
                        ui_log_info("[final] Đã click Đóng");
                        return Ok(());
                    }
                }
                // Fallback: Alt+C (shortcut menu Close)
                ui_log(LogLevel::Warn, "[final] Không tìm Đóng → Alt+C fallback");
                let _ = send_alt_combo(VK_C);
                thread::sleep(Duration::from_millis(500));
                Ok(())
            }
            FinalAction::NewDeclaration => {
                ui_log_info("[final] NewDeclaration — click 'TK Mới' + chờ 3s");
                let btn_tk_moi = form.find_button_by_name("TK Mới")?;
                if let Ok(r) = btn_tk_moi.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    mouse_click_abs(cx, cy);
                } else {
                    let _ = Locator::invoke(&btn_tk_moi);
                }
                // Confirm dialog "Bạn có muốn tạo mới tờ khai?" nếu có
                thread::sleep(Duration::from_millis(300)); // Patch 37.63.46: 500→300ms
                let _ = dialog::handle_all_popups(&self.uia, 2_000)?;
                // Patch 37.63.46: Thay sleep(3000) cứng bằng poll Mã loại hình emptied.
                // Form reset thường xong trong 500-1500ms; sleep 3s LUÔN dư ~1.5-2s/invoice.
                // Patch 37.63.48 (Phase #4): BỎ invalidate_snapshot() ở đây — TK Mới chỉ
                // reset VALUE của các edit, không thay đổi element references hoặc rect
                // positions. Snapshot vẫn hoàn toàn valid; keep → tránh rebuild 3-4s per
                // invoice (big win cho invoice 2-5 trong JOB).
                let deadline = std::time::Instant::now() + Duration::from_millis(3500);
                let mut reset_ok = false;
                while std::time::Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(150));
                    if self.check_stopped().is_err() { break; }
                    if let Ok(el) = form.find_edit_after_label("Mã loại hình:", 0) {
                        let v = Locator::get_value(&el).unwrap_or_default();
                        if v.trim().is_empty() {
                            reset_ok = true;
                            ui_log_info(format!(
                                "[final] TK Mới form reset xong sau {}ms (poll)",
                                3500 - (deadline.saturating_duration_since(std::time::Instant::now())).as_millis()));
                            break;
                        }
                    }
                }
                if !reset_ok {
                    ui_log(LogLevel::Warn,
                        "[final] TK Mới: poll reset timeout 3.5s — form có thể chưa reset, vẫn tiếp tục");
                }
                // Patch 37.19: Form sau TK Mới VẪN đang scroll ở đáy → PHẢI cuộn
                // ngược lên đỉnh, nếu không "Mã loại hình" off-screen → crash ECUS5.
                ui_log_info("[final] TK Mới — scroll form về đỉnh trước khi fill invoice kế");
                self.scroll_form_to_top(form);
                Ok(())
            }
            FinalAction::SwitchFlow(new_flow) => {
                ui_log_info(format!(
                    "[final] SwitchFlow: đóng form {:?} → mở form {:?}", current_flow, new_flow));
                // 1. Đóng form hiện tại
                if let Ok(btn) = form.find_button_by_name("Đóng") {
                    if let Ok(r) = btn.get_bounding_rectangle() {
                        let cx = (r.get_left() + r.get_right()) / 2;
                        let cy = (r.get_top() + r.get_bottom()) / 2;
                        mouse_click_abs(cx, cy);
                        thread::sleep(Duration::from_millis(800));
                        let _ = dialog::handle_all_popups(&self.uia, 2_000)?;
                    }
                }
                // 2. Mở form flow mới qua menu "Tờ khai hải quan"
                thread::sleep(Duration::from_millis(500));
                let menu_item = match new_flow {
                    FlowType::Export => "Đăng ký mới tờ khai xuất khẩu (EDA)",
                    FlowType::Import => "Đăng ký mới tờ khai nhập khẩu (IDA)",
                };
                // Alt+T mở menu "Tờ khai hải quan" (nếu AccessKey khớp), sau đó tìm menu item
                // Thay vì AccessKey (có thể khác), dùng UIA walk menu bar
                if let Err(e) = self.click_menu_item("Tờ khai hải quan", menu_item) {
                    ui_log(LogLevel::Warn, format!(
                        "[final] Không mở được menu → {}: {}", menu_item, e));
                    return Err(anyhow!("SwitchFlow: {}", e));
                }
                // Chờ form mới mở + maximize
                thread::sleep(Duration::from_millis(1500));
                ui_log_info("[final] Đã mở form mới — invoice kế tiếp sẽ tự fill");
                Ok(())
            }
        }
    }

    /// Patch 37.18: Click menu item con qua menu bar (vd. Tờ khai hải quan → Đăng ký mới...)
    fn click_menu_item(&self, menu_name: &str, item_name: &str) -> Result<()> {
        use crate::models::ui_log_info;
        use uiautomation::controls::ControlType;
        use uiautomation::types::{TreeScope, UIProperty};
        use uiautomation::variants::Variant;

        // Tìm ECUS5 main window
        let ecus_hwnd = find_ecus5_main_hwnd()
            .ok_or_else(|| anyhow!("Không tìm thấy cửa sổ ECUS5"))?;
        bring_hwnd_foreground(ecus_hwnd);
        thread::sleep(Duration::from_millis(200));

        let root = self.uia.get_root_element()?;

        // Find menu bar → menu "Tờ khai hải quan"
        let cond_menu = self.uia.create_property_condition(
            UIProperty::Name,
            Variant::from(menu_name),
            None,
        )?;
        let menu = root.find_first(TreeScope::Descendants, &cond_menu)
            .map_err(|e| anyhow!("Không tìm menu '{}': {}", menu_name, e))?;

        ui_log_info(format!("[menu] Click '{}' để mở dropdown", menu_name));
        if let Ok(r) = menu.get_bounding_rectangle() {
            let cx = (r.get_left() + r.get_right()) / 2;
            let cy = (r.get_top() + r.get_bottom()) / 2;
            mouse_click_abs(cx, cy);
        } else {
            let _ = Locator::invoke(&menu);
        }
        thread::sleep(Duration::from_millis(500));

        // Find menu item "Đăng ký mới..."
        let cond_item = self.uia.create_property_condition(
            UIProperty::Name,
            Variant::from(item_name),
            None,
        )?;
        let item = root.find_first(TreeScope::Descendants, &cond_item)
            .map_err(|e| anyhow!("Không tìm menu item '{}': {}", item_name, e))?;

        ui_log_info(format!("[menu] Click menu item '{}'", item_name));
        if let Ok(r) = item.get_bounding_rectangle() {
            let cx = (r.get_left() + r.get_right()) / 2;
            let cy = (r.get_top() + r.get_bottom()) / 2;
            mouse_click_abs(cx, cy);
        } else {
            let _ = Locator::invoke(&item);
        }
        thread::sleep(Duration::from_millis(300));

        // Suppress unused warnings
        let _ = ControlType::MenuItem;
        Ok(())
    }

    fn scroll_form_to_bottom(&self, form: &Locator) {
        use crate::models::ui_log_info;
        let __t = std::time::Instant::now();
        ui_log_info("[scroll_form_to_bottom] Focus form + Ctrl+End + Page Down × 5");
        let _ = form.focus_main();
        // (body below — timing recorded at end)
        self.scroll_form_to_bottom_impl(form);
        timing::record_step("scroll_form_to_bottom", "Form", StepKind::Action,
            __t.elapsed().as_millis(), true, "Ctrl+End + PgDn×5");
    }

    fn scroll_form_to_bottom_impl(&self, form: &Locator) {
        let _ = form.focus_main();
        thread::sleep(Duration::from_millis(100));
        let _ = send_ctrl_end();
        thread::sleep(Duration::from_millis(200));
        for _ in 0..5 {
            let _ = send_key(VK_NEXT);
            thread::sleep(Duration::from_millis(80));
        }
        thread::sleep(Duration::from_millis(300));
        // Patch 37.28: giữ snapshot (khớp tương đối bất biến với scroll) — xem scroll_form_to_top.
    }

    /// Patch 37.19: Scroll container form NGƯỢC lên đầu.
    ///
    /// Sau khi tạo xong 1 tờ khai, form đang bị scroll xuống đáy (do
    /// `scroll_form_to_bottom` ở bước Vận chuyển/Ghi). Khi bấm "TK Mới" để
    /// reset form cho invoice kế tiếp, ECUS5 GIỮ NGUYÊN vị trí scroll ở đáy.
    /// Lúc đó field "Mã loại hình:" nằm ngoài vùng nhìn thấy → `set_field`
    /// gọi `set_focus()` trên control off-screen (đã bị dispose khi reset)
    /// → ECUS5 crash ("Cannot access a disposed object: 'LinkLabel'").
    ///
    /// Giải pháp: focus form → Ctrl+Home → Page Up × 10 để chắc chắn về đỉnh,
    /// rồi set_focus lên chính edit "Mã loại hình:" để WinForms cuộn nó vào
    /// vùng nhìn thấy (scroll-into-view) trước khi invoice kế tiếp fill.
    /// Patch 37.22: Scroll form về đỉnh bằng cách KÉO thanh trượt (thumb) lên trên.
    ///
    /// Keyboard (Ctrl+Home / Page Up) KHÔNG ăn trên form này, và set_focus vào field
    /// gây bấm nhầm. Giải pháp mới: thao tác trực tiếp lên scrollbar dọc giống người
    /// dùng — tìm thumb 'Position' → nhấn giữ chuột trên thumb → kéo thẳng một mạch
    /// lên quá đỉnh track → thả. Windows tự clamp thumb về vị trí min (đỉnh). Chỉ 1
    /// thao tác kéo nên nhanh hơn click Page-up nhiều lần.
    ///
    /// Fallback (không tìm thấy scrollbar/thumb): keyboard Ctrl+Home + Page Up.
    fn scroll_form_to_top(&self, form: &Locator) {
        let __t = std::time::Instant::now();
        self.scroll_form_to_top_impl(form);
        timing::record_step("scroll_form_to_top", "Form", StepKind::Action,
            __t.elapsed().as_millis(), true, "drag scrollbar / Ctrl+Home");
    }

    fn scroll_form_to_top_impl(&self, form: &Locator) {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        use uiautomation::controls::ControlType;
        use uiautomation::types::{TreeScope, UIProperty};
        use uiautomation::variants::Variant;
        use crate::automation::locator::{get_cached_scroll, set_cached_scroll, clear_cached_scroll};

        // Patch 37.63.48 (Phase #4): Cache scrollbar per-HWND qua THREAD-LOCAL (sống
        // qua tất cả invoice trong JOB) thay vì per-Locator (chỉ 1 invoice).
        // Lần đầu toàn JOB: tìm + cache ~3-4s.
        // Mọi lần sau (cùng HWND): hit cache ~400ms (chỉ 2 get_rect + drag).

        let hwnd = form.native_hwnd().unwrap_or(0);
        let cached = get_cached_scroll(hwnd);

        let (sb_el, thumb) = if let Some((s, t)) = cached {
            ui_log_info("[scroll_form_to_top] ✓ L2 cache HIT (HWND thread-local)");
            (s, t)
        } else {
            // Lần đầu toàn thread: find scrollbar (~3-4s)
            ui_log_info("[scroll_form_to_top] Cache miss → UIA find scrollbar lần đầu");
            let scrollbars = form.uia
                .create_property_condition(
                    UIProperty::ControlType,
                    Variant::from(ControlType::ScrollBar as i32),
                    None,
                )
                .ok()
                .and_then(|c| form.form.find_all(TreeScope::Descendants, &c).ok())
                .unwrap_or_default();

            let mut best: Option<uiautomation::UIElement> = None;
            let mut best_h = -1;
            for el in scrollbars {
                if let Ok(r) = el.get_bounding_rectangle() {
                    let (w, h) = (r.get_width(), r.get_height());
                    if h > w && h > best_h {
                        best_h = h;
                        best = Some(el);
                    }
                }
            }

            let sb = match best {
                Some(v) => v,
                None => {
                    ui_log(LogLevel::Warn,
                        "[scroll_form_to_top] Không thấy scrollbar dọc → fallback keyboard");
                    self.scroll_top_keyboard(form);
                    return;
                }
            };

            let thumb_el = form.uia.create_true_condition().ok()
                .and_then(|c| sb.find_all(TreeScope::Children, &c).ok())
                .unwrap_or_default()
                .into_iter()
                .find(|c| c.get_control_type()
                    .map(|t| (t as i32) != (ControlType::Button as i32)).unwrap_or(false));

            let t = match thumb_el {
                Some(t) => t,
                None => {
                    ui_log(LogLevel::Warn,
                        "[scroll_form_to_top] Không thấy thumb → fallback keyboard");
                    self.scroll_top_keyboard(form);
                    return;
                }
            };

            // Lưu vào L2 cache (thread-local, HWND-keyed)
            set_cached_scroll(hwnd, (sb.clone(), t.clone()));
            ui_log_info(format!(
                "[scroll_form_to_top] ✓ Đã cache scrollbar + thumb vào L2 (hwnd={:#x}) — invoice sau sẽ hit", hwnd));
            (sb, t)
        };

        // Lấy rect tươi (thumb đã di chuyển sau scroll trước đó)
        let sb_top = match sb_el.get_bounding_rectangle() {
            Ok(r) => r.get_top(),
            Err(_) => {
                clear_cached_scroll(hwnd);
                ui_log(LogLevel::Warn,
                    "[scroll_form_to_top] Scrollbar L2 stale → clear cache + fallback keyboard");
                self.scroll_top_keyboard(form);
                return;
            }
        };
        let tr = match get_rect(&thumb) {
            Ok(r) => r,
            Err(_) => {
                clear_cached_scroll(hwnd);
                ui_log(LogLevel::Warn,
                    "[scroll_form_to_top] Thumb L2 stale → clear cache + fallback keyboard");
                self.scroll_top_keyboard(form);
                return;
            }
        };

        let cx = tr.x + tr.w / 2;
        let cy = tr.center_y();
        let target_y = sb_top - 40; // overshoot 40px để clamp về min
        ui_log_info(format!(
            "[scroll_form_to_top] Kéo thumb ({},{}) → y={}", cx, cy, target_y));
        mouse_drag_abs(cx, cy, cx, target_y);
        // Patch 37.63.47: 300→150ms. Drag xong form đã scroll ngay; 150ms đủ để
        // VB6 commit WM_VSCROLL event.
        thread::sleep(Duration::from_millis(150));
        // Patch 37.28: giữ snapshot (khớp tương đối bất biến với scroll).
        ui_log_info("[scroll_form_to_top] Done — đã kéo thumb lên đỉnh");
    }

    /// Patch 37.22: Fallback scroll lên đỉnh bằng keyboard (khi không thao tác được
    /// scrollbar). KHÔNG còn set_focus vào field để tránh bấm nhầm.
    fn scroll_top_keyboard(&self, form: &Locator) {
        use crate::models::ui_log_info;
        // Patch 37.63.46: Rút gọn. Trước: focus(100) + Ctrl+Home(150) + PgUp×10(600) +
        // settle(200) = 1050ms. Giờ: focus(50) + Ctrl+Home(200) + PgUp×3(180) + settle(100)
        // = 530ms. Ctrl+Home đã scroll về đỉnh, PgUp×10 dư thừa nhưng giữ ×3 phòng VB6 form
        // có nested pane không bắt Ctrl+Home.
        ui_log_info("[scroll_top_keyboard] Ctrl+Home + PgUp × 3 (fast)");
        let _ = form.focus_main();
        thread::sleep(Duration::from_millis(50));
        let _ = send_ctrl_home();
        thread::sleep(Duration::from_millis(200));
        for _ in 0..3 {
            let _ = send_key(VK_PRIOR);
            thread::sleep(Duration::from_millis(40));
        }
        thread::sleep(Duration::from_millis(100));
        // Patch 37.28: giữ snapshot (khớp tương đối bất biến với scroll).
    }

    /// Patch 37.47: Focus grid tab Danh sách hàng — BẮT BUỘC trước khi F6.
    /// VB6 F6 shortcut chỉ trigger khi focus đang ở grid level.
    ///
    /// User confirm (ảnh Accessibility Insights bản 264 + 268):
    ///   - Click vào ROW (vd Row0) → VB6 enter cell edit mode → F6 không trigger
    ///   - DOUBLE-CLICK vào vùng trống → mở form "Hàng tờ khai xuất" (nhập 1 item thủ công) → sai
    ///   - **SINGLE CLICK vào vùng trống dưới Row0** (trong `pane 'C1TrueDBGrid1'`) → đúng
    ///     → focus ở grid-level → F6 mở dialog Excel
    ///
    /// Strategy: tìm pane 'C1TrueDBGrid1' → SINGLE click sát đáy grid (empty area).
    fn focus_danh_sach_hang_grid(&self, form: &Locator) -> Result<()> {
        let __t = std::time::Instant::now();
        let __r = self.focus_danh_sach_hang_grid_impl(form);
        timing::record_step("focus_danh_sach_hang_grid", "Grid.DSH", StepKind::Full,
            __t.elapsed().as_millis(), __r.is_ok(), "");
        __r
    }

    fn focus_danh_sach_hang_grid_impl(&self, form: &Locator) -> Result<()> {
        use crate::models::ui_log_info;
        let _ = form.focus_main();
        thread::sleep(Duration::from_millis(150));

        // Patch 37.47.2: Target C1TrueDBGrid1 + SINGLE click vùng empty đáy grid
        if let Ok(grid) = form.find_by_name_exact("C1TrueDBGrid1") {
            if let Ok(rect) = grid.get_bounding_rectangle() {
                let cx = (rect.get_left() + rect.get_right()) / 2;
                let cy = rect.get_bottom() - 20;
                ui_log_info(format!(
                    "[focus_grid] Single-click ({},{}) — vùng trống đáy C1TrueDBGrid1",
                    cx, cy));
                mouse_click_abs(cx, cy);
                thread::sleep(Duration::from_millis(400)); // settle focus
                return Ok(());
            }
        }

        // Fallback 1: dùng header "Tên hàng" + offset LỚN xuống (xa khỏi Row0)
        if let Ok(header) = form.find_by_name_exact("Tên hàng (mô tả chi tiết)") {
            if let Ok(rect) = header.get_bounding_rectangle() {
                let cx = (rect.get_left() + rect.get_right()) / 2;
                let cy = rect.get_bottom() + 500;
                ui_log_info(format!(
                    "[focus_grid] Fallback single-click ({},{}) — dưới header 'Tên hàng' 500px", cx, cy));
                mouse_click_abs(cx, cy);
                thread::sleep(Duration::from_millis(400));
                return Ok(());
            }
        }

        // Fallback 2: "Thêm mới" + offset lớn
        if let Ok(btn) = form.find_button_by_name("Thêm mới") {
            if let Ok(rect) = btn.get_bounding_rectangle() {
                let cx = (rect.get_left() + rect.get_right()) / 2;
                let cy = rect.get_bottom() + 500;
                ui_log_info(format!(
                    "[focus_grid] Fallback single-click ({},{}) — dưới 'Thêm mới' 500px", cx, cy));
                mouse_click_abs(cx, cy);
                thread::sleep(Duration::from_millis(400));
                return Ok(());
            }
        }

        // Fallback 3: giữa màn hình (last resort)
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
        unsafe {
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            let cx = sw / 2;
            let cy = sh * 3 / 4;
            ui_log_info(format!("[focus_grid] Last fallback single-click ({},{})", cx, cy));
            mouse_click_abs(cx, cy);
        }
        thread::sleep(Duration::from_millis(400));
        Ok(())
    }

    /// Patch 37.47.2: Nếu form "Hàng tờ khai xuất/nhập" lỡ bị mở (double-click trúng),
    /// dismiss nó để không chặn F6. Gọi trước F6 cho an toàn.
    fn dismiss_item_detail_form_if_open(&self) {
        use crate::models::{ui_log, LogLevel};
        for title in ["Hàng tờ khai xuất", "Hàng tờ khai nhập"] {
            if let Ok(dlg) = Locator::attach(title) {
                ui_log(LogLevel::Warn, format!(
                    "[focus_grid] Phát hiện form '{}' đang mở nhầm → click Đóng", title));
                if let Ok(btn) = dlg.find_button_by_name("Đóng") {
                    if let Ok(r) = btn.get_bounding_rectangle() {
                        let cx = (r.get_left() + r.get_right()) / 2;
                        let cy = (r.get_top() + r.get_bottom()) / 2;
                        mouse_click_abs(cx, cy);
                        thread::sleep(Duration::from_millis(400));
                        // Handle popup confirm nếu có
                        let _ = dialog::handle_all_popups(&self.uia, 2_000);
                    }
                }
            }
        }
    }

    /// Patch 37.57 — Legacy focus grid cho V264.
    /// Phục hồi hành vi focus_danh_sach_hang_grid của bản code đơn version (đã work cho v264).
    /// KHÔNG đụng focus_danh_sach_hang_grid chính vì v268 đang xài phiên bản mới (C1TrueDBGrid1 + single-click đáy).
    fn focus_danh_sach_hang_grid_v264_legacy(&self, form: &Locator) -> Result<()> {
        use crate::models::ui_log_info;
        if let Ok(header) = form.find_by_name_exact("Tên hàng (mô tả chi tiết)") {
            if let Ok(rect) = header.get_bounding_rectangle() {
                let cx = (rect.get_left() + rect.get_right()) / 2;
                let cy = rect.get_bottom() + 40;
                ui_log_info(format!("[focus_grid/v264] Click ({},{}) — dưới header 'Tên hàng'", cx, cy));
                mouse_click_abs(cx, cy);
                thread::sleep(Duration::from_millis(200));
                return Ok(());
            }
        }
        if let Ok(btn) = form.find_button_by_name("Thêm mới") {
            if let Ok(rect) = btn.get_bounding_rectangle() {
                let cx = (rect.get_left() + rect.get_right()) / 2;
                let cy = rect.get_bottom() + 120;
                ui_log_info(format!("[focus_grid/v264] Click ({},{}) — dưới nút 'Thêm mới'", cx, cy));
                mouse_click_abs(cx, cy);
                thread::sleep(Duration::from_millis(200));
                return Ok(());
            }
        }
        use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
        unsafe {
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            let cx = sw * 2 / 5;
            let cy = sh * 2 / 5;
            ui_log_info(format!("[focus_grid/v264] Fallback click ({},{})", cx, cy));
            mouse_click_abs(cx, cy);
        }
        thread::sleep(Duration::from_millis(200));
        Ok(())
    }

    /// Patch 37.62: Đọc STT tờ khai (số thứ tự ECUS cấp) sau Click Ghi thành công.
    ///
    /// Theo Accessibility Insights: STT field là 1 Edit NO-NAME nằm cạnh (ngay bên phải)
    /// text label "STT:" ở top-right form. Trong UIA tree, edit XUẤT HIỆN TRƯỚC text
    /// 'STT:' (reverse of normal label→edit order), nên KHÔNG dùng find_edit_after_label
    /// được. Strategy: tìm text node "STT:" → scan all edits của form → chọn edit
    /// cùng Y center với label STT: và x > label.right (ngay bên phải, offset < 100px).
    ///
    /// Trả Some(number string) nếu đọc được + non-empty + nhìn như số; None nếu không.
    fn read_so_to_khai(&self, form: &Locator) -> Option<String> {
        let __t = std::time::Instant::now();
        let __r = self.read_so_to_khai_impl(form);
        timing::record_step("read_so_to_khai", "Edit.STT", StepKind::Full,
            __t.elapsed().as_millis(), __r.is_some(),
            match &__r { Some(s) => format!("stt={}", s), None => "not_found".to_string() }.as_str());
        __r
    }

    /// Phase #28: đọc STT có retry. Dùng cho IMPORT — invalidate 1 lần (ở caller) rồi đọc
    /// lại vài nhịp vì giá trị có thể cập nhật hơi trễ sau In TK. Element refs đã tươi nên
    /// get_value đọc giá trị HIỆN TẠI mỗi lần; chỉ invalidate thêm ở nhịp giữa cho chắc.
    fn read_so_to_khai_retry(&self, form: &Locator, tries: u32, gap_ms: u64) -> Option<String> {
        for i in 0..tries {
            if i > 0 {
                let _ = self.sleep_interruptible(gap_ms);
                if i % 2 == 0 { form.invalidate_cache(); }
            }
            if let Some(s) = self.read_so_to_khai_impl(form) {
                return Some(s);
            }
        }
        None
    }

    fn read_so_to_khai_impl(&self, form: &Locator) -> Option<String> {
        use crate::models::{ui_log, ui_log_info, LogLevel};

        // Tìm label "STT:" (text node)
        let label_rect = match form.find_by_name_exact("STT:") {
            Ok(el) => get_rect(&el).ok()?,
            Err(_) => {
                // Fallback fuzzy
                match form.find_label_contains("STT:") {
                    Ok(el) => get_rect(&el).ok()?,
                    Err(e) => {
                        ui_log(LogLevel::Warn, format!(
                            "[read_so_to_khai] Không tìm label STT: ({})", e));
                        return None;
                    }
                }
            }
        };

        let label_cy = label_rect.center_y();
        let label_right = label_rect.x + label_rect.w;

        // Patch 37.63.46: Dùng edits_with_rects (snapshot cache) thay vì all_edits +
        // get_rect per element. Trước đây 100+ edit × 50ms UIA call = ~5s wasted.
        // Giờ snapshot đã cache rect, filter in-memory ~0ms. Save ~4s per EXPORT invoice.
        // Thêm EARLY EXIT: tìm được edit sát label (x_dist < 50 + y_diff < 5) → return
        // ngay, không scan tiếp — STT edit luôn nằm sát phải label trong ECUS layout.
        let edits = form.edits_with_rects().ok()?;
        let mut best: Option<(uiautomation::UIElement, i32, i32)> = None;
        for (r, e) in edits {
            let y_diff = (r.center_y() - label_cy).abs();
            if y_diff > 15 { continue; }
            let x_dist = r.x - label_right;
            if x_dist < -5 || x_dist > 300 { continue; }
            if r.w < 30 || r.w > 250 { continue; }
            // Early exit: edit sát label → chắc chắn là STT, không cần scan tiếp
            if x_dist < 50 && y_diff < 5 {
                best = Some((e, x_dist, y_diff));
                break;
            }
            match best {
                None => best = Some((e, x_dist, y_diff)),
                Some((_, best_x, _)) if x_dist < best_x => best = Some((e, x_dist, y_diff)),
                _ => {}
            }
        }

        let (el, x_dist, y_diff) = best?;
        let val = Locator::get_value(&el).unwrap_or_default();
        let val_trim = val.trim();
        if val_trim.is_empty() {
            ui_log(LogLevel::Warn, format!(
                "[read_so_to_khai] Edit cạnh STT: rỗng (x_dist={} y_diff={})", x_dist, y_diff));
            return None;
        }
        // Verify chứa chữ số (STT format: "1089" hoặc "1,089" hoặc dạng khác)
        let has_digit = val_trim.chars().any(|c| c.is_ascii_digit());
        if !has_digit {
            ui_log(LogLevel::Warn, format!(
                "[read_so_to_khai] Giá trị '{}' không chứa số, bỏ qua", val_trim));
            return None;
        }
        ui_log_info(format!(
            "[read_so_to_khai] STT = '{}' (x_dist={} y_diff={})", val_trim, x_dist, y_diff));
        Some(val_trim.to_string())
    }

    // ═══════ Helpers ═══════

    /// Patch 37.17: Set VB6 dropdown field bằng geometry click + keyboard.
    /// VB6 dropdown pane = [edit][button "Open"] — button nằm sát phải edit.
    /// Invoke/click trên ListItem trong VB6 dropdown KHÔNG work (trả OK nhưng không select).
    /// → Luôn dùng KEYBOARD sau khi mở dropdown: gõ value + Enter.
    fn set_dropdown_field(&self, form: &Locator, label: &str, value: &str) -> Result<()> {
        use crate::models::{ui_log, LogLevel, ui_log_info};
        self.check_stopped()?; // Patch 37.30
        ui_log_info(format!("[dropdown] {} = '{}'", label, value));

        // Tìm edit field gần label
        let el = form.find_edit_after_label(label, 0)
            .or_else(|_| form.find_edit_after_label_contains(label.trim_end_matches(':'), 0))?;

        // ── Strategy 1: Focus edit → clear → type value → Tab ──
        // VB6 dropdown edit có thể accept keyboard input trực tiếp
        let _ = el.set_focus();
        thread::sleep(Duration::from_millis(150));
        send_ctrl_a()?;
        thread::sleep(Duration::from_millis(50));
        send_key(VK_DELETE)?;
        thread::sleep(Duration::from_millis(50));
        for ch in value.chars() { let _ = send_char(ch); }
        thread::sleep(Duration::from_millis(150));
        // Tab để commit LostFocus
        send_key(VK_TAB)?;
        thread::sleep(Duration::from_millis(300));

        // Verify: đọc lại giá trị
        let cur = Locator::get_value(&el).unwrap_or_default();
        if cur.contains(value) {
            ui_log_info(format!("[dropdown] Strategy 1 OK: edit value = '{}'", cur));
            return Ok(());
        }
        ui_log(LogLevel::Warn, format!(
            "[dropdown] Strategy 1 fail: typed '{}' but read '{}'. Try geometry click dropdown", value, cur));

        // ── Strategy 2: Geometry click button dropdown → keyboard trong dropdown ──
        if let Ok(r) = el.get_bounding_rectangle() {
            let btn_x = r.get_right() + 8;
            let btn_y = (r.get_top() + r.get_bottom()) / 2;
            ui_log_info(format!(
                "[dropdown] Geometry click dropdown tại ({},{}) — right of edit", btn_x, btn_y));
            mouse_click_abs(btn_x, btn_y);
            thread::sleep(Duration::from_millis(600));

            // Dropdown đang mở → gõ keyboard value → Enter để chọn
            ui_log_info(format!("[dropdown] Keyboard type '{}' + Enter trong dropdown", value));
            for ch in value.chars() { let _ = send_char(ch); }
            thread::sleep(Duration::from_millis(200));
            let _ = send_key(VK_RETURN);
            thread::sleep(Duration::from_millis(400));

            // Tab commit
            let _ = send_key(VK_TAB);
            thread::sleep(Duration::from_millis(200));

            // Verify lần 2
            let cur2 = Locator::get_value(&el).unwrap_or_default();
            if cur2.contains(value) {
                ui_log_info(format!("[dropdown] Strategy 2 OK: edit value = '{}'", cur2));
            } else {
                ui_log(LogLevel::Warn, format!(
                    "[dropdown] Strategy 2: typed but read '{}'. Field có thể cần manual fix", cur2));
            }
            return Ok(());
        }

        ui_log(LogLevel::Warn, "[dropdown] No edit rect available");
        Ok(())
    }

    /// Patch 34: ValuePattern-only (Patch 27 style — proven work cho hầu hết field).
    /// Cho field masked numeric dùng set_field_masked() thay thế.
    /// Patch 37.46: Verify + retry keyboard nếu VB6 "false success" (ValuePattern
    /// trả OK nhưng field vẫn trống) — fix case "Tổng trị giá hóa đơn" đôi khi bị miss.
    fn set_field(&self, form: &Locator, label: &str, value: &str, n: usize) -> Result<()> {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        self.check_stopped()?; // Patch 37.30: dừng ngay trước mỗi field nếu user bấm Ngưng
        let t0 = std::time::Instant::now();
        let el = form.find_edit_after_label(label, n)?;
        let find_ms = t0.elapsed().as_millis();
        let t1 = std::time::Instant::now();
        // Patch 37.63.45: Root cause "đôi lúc XK miss 1-2 field" — UIA set_focus có thể
        // trả Ok nhưng OS focus chưa chuyển (VB6 đang busy xử lý KeyPress/validation
        // của field trước). Khi ValuePattern.set_value chạy, nó set vào edit đúng (vì
        // dùng reference `el`) NHƯNG VB6 LostFocus validation của field TRƯỚC fire LÚC
        // DỊCH FOCUS → có thể clear/reject. Nếu OS focus chưa kịp chuyển sang `el` thì
        // keystroke fallback cũng gõ nhầm chỗ.
        //
        // Fix: set_focus + settle dài hơn (80→140ms) để VB6 kịp xử lý LostFocus field
        // trước, đồng thời chạm mouse (focus_edit_by_click) trong retry/fallback path.
        // Trade-off: +60ms × 25 field × 5 invoice = +7.5s/JOB. Chấp nhận để tin cậy hơn.
        el.set_focus()?;
        thread::sleep(Duration::from_millis(140)); // Patch 37.63.45: 80→140ms

        // Patch 37.58: Nếu ValuePattern fail (read-only, element stale, VB6 lock) →
        // KHÔNG bubble lỗi; invalidate snapshot + re-find + keyboard fallback.
        let set_result = Locator::set_value(&el, value);
        if let Err(e) = set_result {
            ui_log(LogLevel::Warn, format!(
                "[field] '{}' ValuePattern fail ({}), fallback keyboard", label, e));
            form.invalidate_snapshot_full(); // Patch 37.63.50: element stale → clear cả shared
            thread::sleep(Duration::from_millis(150));
            let el2 = form.find_edit_after_label(label, n)?;
            self.focus_edit_by_click(&el2);
            let _ = send_ctrl_a();
            thread::sleep(Duration::from_millis(50));
            let _ = send_key(VK_DELETE);
            thread::sleep(Duration::from_millis(50));
            for ch in value.chars() { let _ = send_char(ch); }
            thread::sleep(Duration::from_millis(200));
            let cur = Locator::get_value(&el2).unwrap_or_default();
            let v_trim = value.trim();
            let c_trim = cur.trim();
            let matched = c_trim == v_trim
                || c_trim.contains(v_trim)
                || (v_trim.contains(c_trim) && !c_trim.is_empty());
            if !matched {
                ui_log(LogLevel::Error, format!(
                    "[field] '{}' keyboard fallback vẫn không set được: read='{}'", label, c_trim));
                return Err(anyhow!("Set field '{}' thất bại (cả ValuePattern + keyboard)", label));
            }
        } else {
            // Patch 37.63.45: tăng settle 120→180ms. VB6 commit value qua ValuePattern
            // KHÔNG trigger KeyPress/Change event ngay; cần settle dài hơn để event fire
            // và validation LostFocus (nếu có) kịp chạy. Verify phía dưới mới detect
            // được "false success" khi VB6 đã clear field.
            thread::sleep(Duration::from_millis(180));

            // Patch 37.46: Verify. Nếu field trống hoặc khác expected → retry bằng keyboard.
            // Patch 37.63.45: NẾU verify fail, DOUBLE-CHECK với 1 re-read sau 100ms nữa
            // (phòng VB6 vừa clear giữa 2 lần đọc). Nếu lần 2 vẫn fail → retry keyboard.
            let v_trim = value.trim();
            if !v_trim.is_empty() {
                let current = Locator::get_value(&el).unwrap_or_default();
                let c_trim = current.trim();
                let matched = c_trim == v_trim || c_trim.contains(v_trim) || v_trim.contains(c_trim) && !c_trim.is_empty();
                if !matched {
                    // Patch 37.63.45: Re-read sau 100ms để confirm VB6 đã validate xong
                    thread::sleep(Duration::from_millis(100));
                    let current2 = Locator::get_value(&el).unwrap_or_default();
                    let c2_trim = current2.trim();
                    let matched2 = c2_trim == v_trim || c2_trim.contains(v_trim) || v_trim.contains(c2_trim) && !c2_trim.is_empty();
                    if !matched2 {
                        ui_log(LogLevel::Warn, format!(
                            "[field] '{}' VB6 false success: set='{}' read='{}' (confirmed after 100ms) → retry keyboard",
                            label, v_trim, c2_trim));
                        self.focus_edit_by_click(&el);
                        let _ = send_ctrl_a();
                        thread::sleep(Duration::from_millis(50));
                        let _ = send_key(VK_DELETE);
                        thread::sleep(Duration::from_millis(50));
                        for ch in value.chars() { let _ = send_char(ch); }
                        thread::sleep(Duration::from_millis(150));
                        // Patch 37.63.45: verify sau keyboard retry
                        let current3 = Locator::get_value(&el).unwrap_or_default();
                        let c3_trim = current3.trim();
                        let matched3 = c3_trim == v_trim || c3_trim.contains(v_trim) || v_trim.contains(c3_trim) && !c3_trim.is_empty();
                        if !matched3 {
                            ui_log(LogLevel::Error, format!(
                                "[field] '{}' keyboard retry CŨNG fail: read='{}' — field có thể là dropdown có validation",
                                label, c3_trim));
                        }
                    }
                }
            }
        }

        let set_ms = t1.elapsed().as_millis();
        ui_log_info(format!("[field] '{}' = '{}' | tìm {}ms, nhập {}ms", label, value, find_ms, set_ms));
        // Patch 37.63.40: ghi timing log
        timing::record_step("set_field", label, StepKind::Find, find_ms, true, "");
        timing::record_step("set_field", label, StepKind::Action, set_ms, true,
            &format!("value={}", value));
        Ok(())
    }

    /// Patch 34 NEW: Keyboard typing cho VB6 masked numeric field.
    /// Số lượng kiện / Tổng trọng lượng — ValuePattern trả OK giả, UI không update.
    /// Phải dùng keyboard focus + type.
    fn set_field_masked(&self, form: &Locator, label: &str, value: &str, n: usize) -> Result<()> {
        use crate::models::ui_log_info;
        self.check_stopped()?; // Patch 37.30
        let t0 = std::time::Instant::now();
        let el = form.find_edit_after_label(label, n)?;
        let find_ms = t0.elapsed().as_millis();

        let t1 = std::time::Instant::now();
        self.focus_edit_by_click(&el);

        // Ctrl+A → Delete → type Unicode chars (gõ như user)
        send_ctrl_a()?;
        thread::sleep(Duration::from_millis(40));
        send_key(VK_DELETE)?;
        thread::sleep(Duration::from_millis(40));
        for ch in value.chars() {
            send_char(ch)?;
        }
        thread::sleep(Duration::from_millis(80));
        let set_ms = t1.elapsed().as_millis();
        ui_log_info(format!("[field/masked] '{}' = '{}' | tìm {}ms, nhập {}ms", label, value, find_ms, set_ms));
        // Patch 37.63.40: ghi timing log
        timing::record_step("set_field_masked", label, StepKind::Find, find_ms, true, "");
        timing::record_step("set_field_masked", label, StepKind::Action, set_ms, true,
            &format!("value={}", value));
        Ok(())
    }

    /// Patch 37.29: Focus 1 edit field CHẮC CHẮN trước khi gõ keyboard.
    ///
    /// Sau khi snapshot khiến field tìm được 0ms, các field điền liên tiếp gần như
    /// không còn khoảng nghỉ → `set_focus` (UIA) nhiều khi CHƯA kịp chuyển OS focus
    /// thì keyboard đã gõ, làm dữ liệu lọt sang field trước (vd. ngày lọt vào 'Số
    /// hóa đơn'). Giải pháp: set_focus + CLICK CHUỘT vào giữa field (rect tươi) để
    /// ép OS focus đúng chỗ, rồi mới gõ.
    fn focus_edit_by_click(&self, el: &uiautomation::UIElement) {
        // Patch 37.40: check stop trước mouse click (gọi rất nhiều lần trong masked fields)
        if self.check_stopped().is_err() { return; }
        let _ = el.set_focus();
        thread::sleep(Duration::from_millis(70));
        if let Ok(r) = el.get_bounding_rectangle() {
            let cx = (r.get_left() + r.get_right()) / 2;
            let cy = (r.get_top() + r.get_bottom()) / 2;
            mouse_click_abs(cx, cy);
            thread::sleep(Duration::from_millis(120));
        } else {
            thread::sleep(Duration::from_millis(80));
        }
    }

    /// Patch 37.40: Sleep interruptible — chia nhỏ thành slices 100ms, trả Err nếu user cancel.
    /// Dùng thay thread::sleep ở các wait >= 500ms (f2 popup, Ghi popup, etc.).
    fn sleep_interruptible(&self, total_ms: u64) -> Result<()> {
        let mut remaining = total_ms;
        while remaining > 0 {
            self.check_stopped()?;
            let slice = remaining.min(100);
            thread::sleep(Duration::from_millis(slice));
            remaining = remaining.saturating_sub(slice);
        }
        Ok(())
    }

    /// Patch 37.3: ValuePattern variant với label fuzzy (contains).
    fn set_field_fuzzy(&self, form: &Locator, label_partial: &str, value: &str, n: usize) -> Result<()> {
        use crate::models::ui_log_info;
        self.check_stopped()?; // Patch 37.30
        let t0 = std::time::Instant::now();
        let el = form.find_edit_after_label_contains(label_partial, n)?;
        let find_ms = t0.elapsed().as_millis();
        let t1 = std::time::Instant::now();
        el.set_focus()?;
        Locator::set_value(&el, value)?;
        let set_ms = t1.elapsed().as_millis();
        ui_log_info(format!("[field/fuzzy] '{}' = '{}' | tìm {}ms, nhập {}ms", label_partial, value, find_ms, set_ms));
        timing::record_step("set_field_fuzzy", label_partial, StepKind::Find, find_ms, true, "");
        timing::record_step("set_field_fuzzy", label_partial, StepKind::Action, set_ms, true,
            &format!("value={}", value));
        Ok(())
    }

    /// Patch 37.4: Debug helper — log tên tất cả element có Name chứa `partial`
    /// để diagnose khi UIA lookup fail. Dùng lowercase so sánh cho an toàn.
    fn dump_labels_containing(&self, form: &Locator, partial_lower: &str) {
        use crate::models::{ui_log, LogLevel};
        use uiautomation::types::TreeScope;
        let cond = match form.uia.create_true_condition() {
            Ok(c) => c,
            Err(_) => return,
        };
        let all = match form.form.find_all(TreeScope::Descendants, &cond) {
            Ok(a) => a,
            Err(_) => return,
        };
        let needle = partial_lower.to_lowercase();
        let mut count = 0;
        for el in all.iter().take(200) {
            if let Ok(name) = el.get_name() {
                if !name.is_empty() && name.to_lowercase().contains(&needle) {
                    let ct = el.get_control_type().map(|t| format!("{:?}", t)).unwrap_or_default();
                    ui_log(LogLevel::Warn,
                        format!("  [dump] Name='{}' Type={}", name, ct));
                    count += 1;
                    if count >= 15 { break; }
                }
            }
        }
        if count == 0 {
            ui_log(LogLevel::Warn,
                format!("  [dump] KHÔNG có label nào chứa '{}' → VB6 có thể vẽ label graphical", partial_lower));
        }
    }

    /// Patch 37.10: Tìm label bằng UIA (fuzzy), lấy bounding rect, mouse click vào
    /// vùng bên PHẢI label (offset +80px, cùng Y center) — đó là nơi Edit nằm.
    /// Trả true nếu click thành công, false nếu không tìm được label hoặc rect.
    fn click_edit_right_of_label(&self, form: &Locator, label_partial: &str) -> bool {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        match form.find_label_contains(label_partial) {
            Ok(label_el) => {
                match label_el.get_bounding_rectangle() {
                    Ok(r) => {
                        // Click vào vùng bên phải label: right edge + 40px, center Y
                        let click_x = r.get_right() + 40;
                        let click_y = (r.get_top() + r.get_bottom()) / 2;
                        ui_log_info(format!(
                            "[click_edit_right] label '{}' rect=({},{},{},{}), click tại ({},{})",
                            label_partial, r.get_left(), r.get_top(), r.get_right(), r.get_bottom(),
                            click_x, click_y
                        ));
                        mouse_click_abs(click_x, click_y);
                        true
                    }
                    Err(e) => {
                        ui_log(LogLevel::Warn,
                            format!("[click_edit_right] Không lấy được rect label '{}': {}", label_partial, e));
                        false
                    }
                }
            }
            Err(e) => {
                ui_log(LogLevel::Warn,
                    format!("[click_edit_right] Không tìm thấy label chứa '{}': {}", label_partial, e));
                false
            }
        }
    }

    /// Patch 37.3: Keyboard typing variant với label fuzzy (contains).
    fn set_field_masked_fuzzy(&self, form: &Locator, label_partial: &str, value: &str, n: usize) -> Result<()> {
        use crate::models::ui_log_info;
        self.check_stopped()?; // Patch 37.30
        let t0 = std::time::Instant::now();
        let el = form.find_edit_after_label_contains(label_partial, n)?;
        let find_ms = t0.elapsed().as_millis();
        let t1 = std::time::Instant::now();
        self.focus_edit_by_click(&el);
        send_ctrl_a()?;
        thread::sleep(Duration::from_millis(40));
        send_key(VK_DELETE)?;
        thread::sleep(Duration::from_millis(40));
        for ch in value.chars() {
            send_char(ch)?;
        }
        thread::sleep(Duration::from_millis(80));
        let set_ms = t1.elapsed().as_millis();
        ui_log_info(format!("[field/masked-fuzzy] *{}* n={} = '{}' | tìm {}ms, nhập {}ms",
            label_partial, n, value, find_ms, set_ms));
        timing::record_step("set_field_masked_fuzzy", label_partial, StepKind::Find, find_ms, true, "");
        timing::record_step("set_field_masked_fuzzy", label_partial, StepKind::Action, set_ms, true,
            &format!("value={} n={}", value, n));
        Ok(())
    }

    fn set_field_number(&self, form: &Locator, label: &str, value: f64) -> Result<()> {
        let s = if value == value.trunc() {
            format!("{}", value as i64)
        } else {
            format!("{:.2}", value)
        };
        self.set_field(form, label, &s, 0)
    }

    /// Patch 35: Numeric field dùng keyboard typing (cho VB6 masked numeric).
    fn set_field_number_masked(&self, form: &Locator, label: &str, value: f64) -> Result<()> {
        let s = if value == value.trunc() {
            format!("{}", value as i64)
        } else {
            format!("{:.2}", value)
        };
        self.set_field_masked(form, label, &s, 0)
    }

    fn set_field_in_section(
        &self,
        form: &Locator,
        section: &str,
        label: &str,
        n: usize,
        value: &str,
    ) -> Result<()> {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        self.check_stopped()?; // Patch 37.30
        let t0 = std::time::Instant::now();
        let el = form.find_edit_in_section(section, label, n)?;
        let find_ms = t0.elapsed().as_millis();
        let t1 = std::time::Instant::now();
        el.set_focus()?;
        thread::sleep(Duration::from_millis(80)); // Patch 37.46

        // Patch 37.58: ValuePattern fail → keyboard fallback (giống set_field).
        let set_result = Locator::set_value(&el, value);
        if let Err(e) = set_result {
            ui_log(LogLevel::Warn, format!(
                "[field/section] [{}] '{}' ValuePattern fail ({}), fallback keyboard",
                section, label, e));
            form.invalidate_snapshot_full(); // Patch 37.63.50: element stale → clear cả shared
            thread::sleep(Duration::from_millis(150));
            let el2 = form.find_edit_in_section(section, label, n)?;
            self.focus_edit_by_click(&el2);
            let _ = send_ctrl_a();
            thread::sleep(Duration::from_millis(50));
            let _ = send_key(VK_DELETE);
            thread::sleep(Duration::from_millis(50));
            for ch in value.chars() { let _ = send_char(ch); }
            thread::sleep(Duration::from_millis(200));
            let cur = Locator::get_value(&el2).unwrap_or_default();
            let v_trim = value.trim();
            let c_trim = cur.trim();
            if c_trim != v_trim && !c_trim.contains(v_trim) && !v_trim.contains(c_trim) {
                ui_log(LogLevel::Error, format!(
                    "[field/section] [{}] '{}' keyboard fallback fail: read='{}'",
                    section, label, c_trim));
                return Err(anyhow!("Set field section '{}' / '{}' thất bại", section, label));
            }
        } else {
            thread::sleep(Duration::from_millis(120)); // Patch 37.46: settle 0→120ms

            // Patch 37.46: Verify + retry keyboard
            let v_trim = value.trim();
            if !v_trim.is_empty() {
                let current = Locator::get_value(&el).unwrap_or_default();
                let c_trim = current.trim();
                if c_trim != v_trim && !c_trim.contains(v_trim) {
                    ui_log(LogLevel::Warn, format!(
                        "[field/section] [{}] '{}' false success: set='{}' read='{}' → retry keyboard",
                        section, label, v_trim, c_trim));
                    self.focus_edit_by_click(&el);
                    let _ = send_ctrl_a();
                    thread::sleep(Duration::from_millis(50));
                    let _ = send_key(VK_DELETE);
                    thread::sleep(Duration::from_millis(50));
                    for ch in value.chars() { let _ = send_char(ch); }
                    thread::sleep(Duration::from_millis(150));
                }
            }
        }

        let set_ms = t1.elapsed().as_millis();
        ui_log_info(format!("[field/section] [{}] '{}' = '{}' | tìm {}ms, nhập {}ms",
            section, label, value, find_ms, set_ms));
        let tag = format!("{}/{}", section, label);
        timing::record_step("set_field_in_section", &tag, StepKind::Find, find_ms, true, "");
        timing::record_step("set_field_in_section", &tag, StepKind::Action, set_ms, true,
            &format!("value={}", value));
        Ok(())
    }

    /// Patch 37.43: Set field với edit nằm BÊN DƯỚI label (layout table-header).
    /// Dùng cho IDA "Số vận đơn:" — label row + edit trong bảng 5 dòng bên dưới.
    /// Patch 37.46: Verify + retry keyboard nếu VB6 false success.
    fn set_field_below_label(
        &self,
        form: &Locator,
        label: &str,
        value: &str,
        n: usize,
    ) -> Result<()> {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        self.check_stopped()?;
        let t0 = std::time::Instant::now();
        let el = form.find_edit_below_label(label, n)?;
        let find_ms = t0.elapsed().as_millis();
        let t1 = std::time::Instant::now();
        el.set_focus()?;
        thread::sleep(Duration::from_millis(80));
        Locator::set_value(&el, value)?;
        thread::sleep(Duration::from_millis(120));

        let v_trim = value.trim();
        if !v_trim.is_empty() {
            let current = Locator::get_value(&el).unwrap_or_default();
            let c_trim = current.trim();
            if c_trim != v_trim && !c_trim.contains(v_trim) {
                ui_log(LogLevel::Warn, format!(
                    "[field/below] '{}' false success: set='{}' read='{}' → retry keyboard",
                    label, v_trim, c_trim));
                self.focus_edit_by_click(&el);
                let _ = send_ctrl_a();
                thread::sleep(Duration::from_millis(50));
                let _ = send_key(VK_DELETE);
                thread::sleep(Duration::from_millis(50));
                for ch in value.chars() { let _ = send_char(ch); }
                thread::sleep(Duration::from_millis(150));
            }
        }

        let set_ms = t1.elapsed().as_millis();
        ui_log_info(format!("[field/below] '{}' = '{}' | tìm {}ms, nhập {}ms",
            label, value, find_ms, set_ms));
        timing::record_step("set_field_below_label", label, StepKind::Find, find_ms, true, "");
        timing::record_step("set_field_below_label", label, StepKind::Action, set_ms, true,
            &format!("value={}", value));
        Ok(())
    }

    fn field_has_value(&self, form: &Locator, label: &str, n: usize) -> Result<bool> {
        let el = form.find_edit_after_label(label, n)?;
        let v = Locator::get_value(&el).unwrap_or_default();
        Ok(!v.trim().is_empty())
    }

    fn set_field_with_f2(&self, form: &Locator, label: &str, value: &str) -> Result<()> {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        self.check_stopped()?; // Patch 37.30

        // Patch 37.60: Settle 500ms cho field trước (Mã loại hình E11/E42) commit
        // validation hoàn tất — ECUS auto-fill description + validate xong mới unlock
        // field kế tiếp. Nếu F2 bắn trong lúc validation chạy → popup KHÔNG mở.
        thread::sleep(Duration::from_millis(500));

        let t_find = std::time::Instant::now();
        let el = match form.find_edit_after_label(label, 0) {
            Ok(e) => e,
            Err(e) => {
                ui_log(LogLevel::Error, format!("[set_field_with_f2] Không tìm thấy field '{}': {}", label, e));
                return Err(e);
            }
        };
        let find_ms = t_find.elapsed().as_millis();

        // Patch 37.60: Retry F2 up to 3 attempts với timeout + settle tăng dần.
        // Nếu popup KHÔNG mở sau cả 3 → HARD FAIL (user yêu cầu: "phải F2 trước rồi
        // mới nhập dữ liệu vào"). Không bypass sang set_value raw vì field sẽ ở trạng
        // thái read-only → crash "Cannot call SetValue on read only value".
        let f2_timeouts_ms: [u64; 3] = [8000, 10000, 12000];
        let settle_before_f2_ms: [u64; 3] = [250, 500, 800];
        let settle_after_f2_ms: [u64; 3] = [400, 600, 800];

        let mut popup_opened = false;
        let mut popup_ms_total: u128 = 0;
        for attempt in 0..3 {
            self.check_stopped()?;

            // Mỗi attempt sau attempt 0: invalidate snapshot + re-find element.
            let el_cur = if attempt > 0 {
                form.invalidate_snapshot_full(); // Patch 37.63.50: retry attempt → stale → clear cả shared
                thread::sleep(Duration::from_millis(300));
                form.find_edit_after_label(label, 0).unwrap_or_else(|_| el.clone())
            } else {
                el.clone()
            };

            // CHẮC CHẮN focus: click chuột vào center field (không chỉ set_focus).
            // set_focus thuần đôi khi KHÔNG chuyển OS focus trên VB6 form busy.
            self.focus_edit_by_click(&el_cur);
            self.sleep_interruptible(settle_before_f2_ms[attempt])?;

            self.press_f2()?;
            self.sleep_interruptible(settle_after_f2_ms[attempt])?;

            let t_popup = std::time::Instant::now();
            let handled = dialog::handle_all_popups(&self.uia, f2_timeouts_ms[attempt]);
            popup_ms_total += t_popup.elapsed().as_millis();

            match &handled {
                Ok(v) if !v.is_empty() => {
                    ui_log(LogLevel::Success, format!(
                        "[set_field_with_f2] attempt {}/3: xử lý {} popup",
                        attempt + 1, v.len()));
                    for (i, h) in v.iter().enumerate() {
                        ui_log_info(format!("  popup #{}: text='{}', action={:?}, rule={:?}",
                            i + 1, h.text, h.action_taken, h.matched_rule));
                    }
                    popup_opened = true;
                    break;
                }
                Ok(_) => {
                    ui_log(LogLevel::Warn, format!(
                        "[set_field_with_f2] attempt {}/3: KHÔNG thấy popup trong {}ms — retry với settle dài hơn",
                        attempt + 1, f2_timeouts_ms[attempt]));
                }
                Err(e) => {
                    // handle_all_popups fail (vd. user cancel) → không retry, bubble
                    ui_log(LogLevel::Error, format!(
                        "[set_field_with_f2] attempt {}/3: handle_all_popups fail: {}",
                        attempt + 1, e));
                    return Err(anyhow!("handle_all_popups error: {}", e));
                }
            }
        }

        if !popup_opened {
            // Patch 37.60: HARD FAIL khi F2 không mở popup. User explicit request:
            // "để luôn luôn chờ, phải F2 trước rồi mới nhập dữ liệu vào".
            let msg = format!(
                "Field '{}' popup F2 không mở sau 3 attempts (tổng {}ms chờ). \
                 Nguyên nhân có thể: focus field sai, ECUS treo, hoặc validation \
                 field trước chưa xong. Dừng để user kiểm tra thủ công.",
                label, popup_ms_total);
            ui_log(LogLevel::Error, format!("[set_field_with_f2] HARD FAIL: {}", msg));
            return Err(anyhow!("{}", msg));
        }

        thread::sleep(Duration::from_millis(300));

        // Re-find element để có fresh reference sau popup.
        let el2 = form.find_edit_after_label(label, 0).unwrap_or_else(|_| el.clone());

        let t_set = std::time::Instant::now();
        let _ = el2.set_focus();
        thread::sleep(Duration::from_millis(80));

        // ValuePattern-first with keyboard fallback (giống set_field).
        let res = match Locator::set_value(&el2, value) {
            Ok(()) => {
                thread::sleep(Duration::from_millis(120));
                let cur = Locator::get_value(&el2).unwrap_or_default();
                let v_trim = value.trim();
                let c_trim = cur.trim();
                let matched = c_trim == v_trim
                    || c_trim.contains(v_trim)
                    || (v_trim.contains(c_trim) && !c_trim.is_empty());
                if matched {
                    Ok(())
                } else {
                    ui_log(LogLevel::Warn, format!(
                        "[set_field_with_f2] '{}' VB6 false success: set='{}' read='{}' → retry keyboard",
                        label, v_trim, c_trim));
                    self.focus_edit_by_click(&el2);
                    let _ = send_ctrl_a();
                    thread::sleep(Duration::from_millis(50));
                    let _ = send_key(VK_DELETE);
                    thread::sleep(Duration::from_millis(50));
                    for ch in value.chars() { let _ = send_char(ch); }
                    thread::sleep(Duration::from_millis(150));
                    Ok(())
                }
            }
            Err(e) => {
                ui_log(LogLevel::Warn, format!(
                    "[set_field_with_f2] '{}' ValuePattern fail ({}), fallback keyboard", label, e));
                form.invalidate_snapshot_full(); // Patch 37.63.50: element stale → clear cả shared
                thread::sleep(Duration::from_millis(100));
                let el3 = form.find_edit_after_label(label, 0).unwrap_or(el2);
                self.focus_edit_by_click(&el3);
                let _ = send_ctrl_a();
                thread::sleep(Duration::from_millis(50));
                let _ = send_key(VK_DELETE);
                thread::sleep(Duration::from_millis(50));
                for ch in value.chars() { let _ = send_char(ch); }
                thread::sleep(Duration::from_millis(200));
                let cur = Locator::get_value(&el3).unwrap_or_default();
                if cur.trim().contains(value.trim())
                    || (value.trim().contains(cur.trim()) && !cur.trim().is_empty())
                {
                    Ok(())
                } else {
                    ui_log(LogLevel::Error, format!(
                        "[set_field_with_f2] '{}' keyboard fallback fail: read='{}'",
                        label, cur));
                    Err(anyhow!("Set field '{}' thất bại (ValuePattern + keyboard đều fail)", label))
                }
            }
        };
        let set_ms = t_set.elapsed().as_millis();
        ui_log_info(format!(
            "[field/f2] '{}' = '{}' | tìm {}ms, popup {}ms, nhập {}ms",
            label, value, find_ms, popup_ms_total, set_ms));
        timing::record_step("set_field_with_f2", label, StepKind::Find, find_ms, true, "");
        timing::record_step("set_field_with_f2", label, StepKind::Wait, popup_ms_total, true,
            "F2 popup");
        timing::record_step("set_field_with_f2", label, StepKind::Action, set_ms, res.is_ok(),
            &format!("value={}", value));
        res
    }

    fn switch_to_tab(&self, form: &Locator, tab_name: &str) -> Result<()> {
        self.check_stopped()?; // Patch 37.40
        let t0 = std::time::Instant::now();
        let tab_r = form.find_by_name_exact(tab_name);
        let find_ms = t0.elapsed().as_millis();
        timing::record_step("switch_to_tab", tab_name, StepKind::Find, find_ms, tab_r.is_ok(), "");
        let tab = tab_r?;
        let t1 = std::time::Instant::now();
        let inv_r = Locator::invoke(&tab);
        let act_ms = t1.elapsed().as_millis();
        timing::record_step("switch_to_tab", tab_name, StepKind::Action, act_ms, inv_r.is_ok(), "invoke");
        inv_r?;
        form.invalidate_cache();
        // Patch 37.63.50 (Phase #6): CHỈ clear local snapshot (invalidate_snapshot).
        // KHÔNG clear shared cache nữa — shared cache keyed per (HWND, tab) sẽ giữ
        // snapshot tab cũ dưới key cũ, snapshot tab mới sẽ build và save dưới key mới.
        // Quay lại tab cũ ở invoice sau → HIT cache.
        form.invalidate_snapshot();
        form.set_current_tab(tab_name); // Patch 37.63.50: update tab tag cho L2 cache key
        Ok(())
    }

    /// Patch 37.44: Dispatcher — detect version ECUS5 rồi gọi flow tương ứng.
    /// - 6.0.264 (máy cũ): dialog "Nhập danh mục hàng từ tập tin", nút "Ghi"
    /// - 6.0.268 (máy mới): dialog "Nhập danh sách hàng từ file Excel", nút "Thực hiện"
    /// - Khác: throw error đặc biệt "ECUS_VERSION_UNSUPPORTED:X" → app.rs show popup.
    fn import_hang_from_excel(&self, form: &Locator, xlsx_path: &Path) -> Result<()> {
        let __t = std::time::Instant::now();
        let __r = self.import_hang_from_excel_impl(form, xlsx_path);
        timing::record_step("import_hang_from_excel",
            xlsx_path.file_name().and_then(|s| s.to_str()).unwrap_or("?"),
            StepKind::Full, __t.elapsed().as_millis(), __r.is_ok(),
            match &__r { Err(e) => format!("err={}", e), Ok(_) => String::new() }.as_str());
        __r
    }

    fn import_hang_from_excel_impl(&self, form: &Locator, xlsx_path: &Path) -> Result<()> {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        let ver = self.detect_ecus_version()?;
        match ver {
            EcusVersion::V264 => {
                ui_log_info("[import_hang] Detect ECUS version 6.0.264 → flow v264");
                self.import_hang_v264(form, xlsx_path)
            }
            EcusVersion::V268 => {
                ui_log_info("[import_hang] Detect ECUS version 6.0.268 → flow v268");
                self.import_hang_v268(form, xlsx_path)
            }
            EcusVersion::Unknown(v) => {
                ui_log(LogLevel::Error, format!(
                    "⚠ ECUS5 version '{}' chưa support — vui lòng liên hệ IT cập nhật tool", v));
                Err(anyhow!("ECUS_VERSION_UNSUPPORTED:{}", v))
            }
        }
    }

    /// Patch 37.44: Parse version từ main window title.
    /// Title mẫu: "ECUS5-VNACCS 2018 (Electronic Customs Service) Version: 6.0.268 Lastupdate: 18/12/2026 (Demo Version) - [...]"
    fn detect_ecus_version(&self) -> Result<EcusVersion> {
        let main = Locator::attach_main_only()?;
        let title = main.window_title();
        let ver = parse_version_from_title(&title).unwrap_or_else(|| "?".into());
        Ok(match ver.as_str() {
            "6.0.264" => EcusVersion::V264,
            "6.0.268" => EcusVersion::V268,
            _ => EcusVersion::Unknown(ver),
        })
    }

    /// Patch 37.45 (v268): Chờ popup "Thông báo" có nút OK rồi click OK.
    /// Dùng cho popup "Đã nhập xong" (sau Thực hiện import Excel) và
    /// "Đã ghi xong" (sau Ghi form tờ khai). Bản 6.0.268 đổi popup từ Yes/No
    /// thành OK-only, handle_all_popups rules cũ có thể miss.
    ///
    /// Patch 37.45.1: UIA name của window là ' Thông báo' (có LEADING SPACE)
    /// → exact match fail. Scan all Window descendants, match name.contains("Thông báo").
    /// Trả true nếu đã click được OK, false nếu timeout.
    fn wait_and_click_ok_popup(&self, timeout_ms: u64) -> bool {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        use uiautomation::controls::ControlType;
        use uiautomation::types::{TreeScope, UIProperty};
        use uiautomation::variants::Variant;
        let start = std::time::Instant::now();
        let mut log_once = true;
        while start.elapsed().as_millis() < timeout_ms as u128 {
            if self.check_stopped().is_err() { return false; }
            if let Ok(uia) = uiautomation::UIAutomation::new() {
                if let Ok(root) = uia.get_root_element() {
                    // Scan tất cả Window descendants (popup là Window con của ECUS5)
                    let cond_win = uia.create_property_condition(
                        UIProperty::ControlType,
                        Variant::from(ControlType::Window as i32),
                        None,
                    );
                    if let Ok(cw) = cond_win {
                        if let Ok(windows) = root.find_all(TreeScope::Descendants, &cw) {
                            for w in windows {
                                let name = w.get_name().unwrap_or_default();
                                // Tolerant match: contains "Thông báo" (leading/trailing space OK)
                                if !name.contains("Thông báo") { continue; }
                                // Tìm button có name chứa "OK" trong popup này
                                let cond_btn = uia.create_property_condition(
                                    UIProperty::ControlType,
                                    Variant::from(ControlType::Button as i32),
                                    None,
                                );
                                if let Ok(cb) = cond_btn {
                                    if let Ok(btns) = w.find_all(TreeScope::Descendants, &cb) {
                                        for b in btns {
                                            let bname = b.get_name().unwrap_or_default();
                                            let t = bname.trim();
                                            // Match OK (có thể có icon prefix, strip whitespace)
                                            if t == "OK" || t == "Ok" || t.contains("OK") {
                                                if let Ok(r) = b.get_bounding_rectangle() {
                                                    let cx = (r.get_left() + r.get_right()) / 2;
                                                    let cy = (r.get_top() + r.get_bottom()) / 2;
                                                    mouse_click_abs(cx, cy);
                                                    ui_log_info(format!(
                                                        "[popup/v268] Click OK popup '{}' tại ({},{})",
                                                        name.trim(), cx, cy));
                                                    thread::sleep(Duration::from_millis(400));
                                                    return true;
                                                }
                                            }
                                        }
                                    }
                                }
                                // Dialog match nhưng không tìm được OK button → log một lần
                                if log_once {
                                    ui_log(LogLevel::Warn, format!(
                                        "[popup/v268] Thấy popup '{}' nhưng chưa tìm được button OK — retry",
                                        name.trim()));
                                    log_once = false;
                                }
                            }
                        }
                    }
                }
            }
            // Patch 37.63.45: 250→100ms. Popup "Đã nhập xong"/"Đã ghi xong" xuất hiện
            // theo thời điểm GemBox parse xong (~15-20s), nhưng khi popup xuất hiện
            // thì hiện ~instant → cần poll nhanh để click OK càng sớm càng tốt.
            thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// Patch 37.49: Tìm + click nút "Chọn file EXCEL..." / "Chọn tập tin..." từ UIA ROOT.
    ///
    /// Root cause lỗi "Không tìm thấy button": Locator::attach scope button search vào
    /// dialog window (con của ECUS5 main). Khi dialog modal gắn parent khác hoặc UIA tree
    /// chưa settle → find_button trong dialog trả rỗng dù nút có thật.
    ///
    /// Fix: quét TẤT CẢ Button từ root (toàn bộ windows), match name.contains(partial),
    /// click qua mouse. Retry tới timeout. Dump tên nút nếu fail để chẩn đoán.
    /// Trả true nếu click được.
    fn click_choose_file_from_root(&self, partials: &[&str], alt_key: Option<u16>, timeout_ms: u64) -> bool {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        use uiautomation::controls::ControlType;
        use uiautomation::types::{TreeScope, UIProperty};
        use uiautomation::variants::Variant;
        let start = std::time::Instant::now();
        let mut dumped = false;
        let mut alt_tried = false;
        while start.elapsed().as_millis() < timeout_ms as u128 {
            if self.check_stopped().is_err() { return false; }
            if let Ok(uia) = uiautomation::UIAutomation::new() {
                if let Ok(root) = uia.get_root_element() {
                    let cond_btn = uia.create_property_condition(
                        UIProperty::ControlType,
                        Variant::from(ControlType::Button as i32),
                        None,
                    );
                    if let Ok(cb) = cond_btn {
                        if let Ok(btns) = root.find_all(TreeScope::Descendants, &cb) {
                            // Thử match
                            for b in &btns {
                                let bname = b.get_name().unwrap_or_default();
                                if partials.iter().any(|p| bname.contains(p)) {
                                    if let Ok(r) = b.get_bounding_rectangle() {
                                        let cx = (r.get_left() + r.get_right()) / 2;
                                        let cy = (r.get_top() + r.get_bottom()) / 2;
                                        // Bỏ qua nếu rect = 0 (button ẩn/stale)
                                        if r.get_right() > r.get_left() && r.get_bottom() > r.get_top() {
                                            mouse_click_abs(cx, cy);
                                            ui_log_info(format!(
                                                "[choose_file] Click nút '{}' tại ({},{}) (từ root)",
                                                bname.trim(), cx, cy));
                                            thread::sleep(Duration::from_millis(400));
                                            return true;
                                        }
                                    }
                                }
                            }
                            // Chưa match — dump 1 lần sau ~2s để biết tên nút thực tế
                            if !dumped && start.elapsed().as_millis() > 2000 {
                                let names: Vec<String> = btns.iter()
                                    .filter_map(|b| b.get_name().ok())
                                    .filter(|n| !n.trim().is_empty())
                                    .collect();
                                ui_log(LogLevel::Warn, format!(
                                    "[choose_file] Chưa thấy nút khớp {:?}. Các nút hiện có: [{}]",
                                    partials, names.join(" | ")));
                                dumped = true;
                            }
                        }
                    }
                }
            }
            // Patch 37.49: Sau ~3s root-scan chưa được → thử AccessKey (Alt+<key>) 1 lần.
            // Nút "Chọn file EXCEL..." có AccessKey Alt+e → bấm Alt+E mở OS file dialog.
            if let Some(vk) = alt_key {
                if !alt_tried && start.elapsed().as_millis() > 3000 {
                    ui_log(LogLevel::Warn,
                        "[choose_file] Root-scan chưa được → thử AccessKey Alt+<key>");
                    let _ = send_alt_combo(vk);
                    alt_tried = true;
                    thread::sleep(Duration::from_millis(800));
                    // Sau Alt+key, nếu OS file dialog mở → coi như thành công
                    if find_file_dialog_hwnd().is_some() {
                        ui_log_info("[choose_file] Alt+<key> đã mở OS file dialog");
                        return true;
                    }
                }
            }
            thread::sleep(Duration::from_millis(300));
        }
        false
    }

    /// Patch 37.45: Xử lý popup sau Ghi/Thực hiện theo version.
    /// - V268: popup OK-only → wait_and_click_ok_popup trước, fallback handle_all_popups.
    /// - V264 (và unknown): handle_all_popups như cũ.
    fn handle_post_action_popup(&self, timeout_ms: u64) -> Result<Vec<HandledDialog>> {
        let ver = self.detect_ecus_version()
            .unwrap_or(EcusVersion::Unknown("?".into()));
        if matches!(ver, EcusVersion::V268) {
            // Thử OK popup trước (fast path cho v268)
            self.wait_and_click_ok_popup(timeout_ms.min(10_000));
            // Rồi handle_all_popups phòng còn popup khác (chênh lệch giá, v.v.)
            dialog::handle_all_popups(&self.uia, 10_000)
        } else {
            dialog::handle_all_popups(&self.uia, timeout_ms)
        }
    }

    /// Patch 37.44 — v6.0.268: Dialog "Nhập danh sách hàng từ file Excel", nút "Thực hiện".
    fn import_hang_v268(&self, form: &Locator, xlsx_path: &Path) -> Result<()> {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        self.check_stopped()?;
        // Patch 37.47.2: Dismiss form "Hàng tờ khai xuất/nhập" nếu lỡ mở (từ click sai trước đó)
        self.dismiss_item_detail_form_if_open();
        ui_log_info("[import_hang/v268] Single-click grid trước khi F6 (bắt buộc)");
        self.focus_danh_sach_hang_grid(form)?;
        thread::sleep(Duration::from_millis(500)); // Patch 37.47.2: 700→500ms (focus_grid đã có 400ms settle)

        // Patch 37.51: Clear popup "Dữ liệu đã thay đổi..." (hoặc popup khác) có thể hiện
        // SAU single-click grid và TRƯỚC F6 — chặn F6 không mở được Import dialog.
        // Rule mới trong DEFAULT_RULES (patch 37.51) match "Dữ liệu đã thay đổi" → ClickYes.
        let _ = dialog::handle_all_popups(&self.uia, 1500);

        ui_log_info("[import_hang/v268] Gửi F6");
        self.press_f6()?;
        // Patch 37.63.45/46: User confirm F6→dialog thường mất 2-3s (ECUS VB6 build modal).
        // Poll 80ms × ~45 = max 3.6s, exit ngay khi dialog ready. Trước đây sleep 1200ms
        // cứng (dialog chưa kịp mở 50% case) → retry path chạy thêm ~2s. Giờ 3.6s timeout
        // bao phủ 95% case, không cần retry.
        let dlg_opened_early = wait_attach("Nhập danh sách hàng từ file Excel", 3600).is_ok();
        if !dlg_opened_early {
            // Dialog chưa mở sau 3.6s → nhiều khả năng popup chặn F6; clear rồi retry
            let _ = dialog::handle_all_popups(&self.uia, 500);
        }

        // Patch 37.47: Retry F6 nếu dialog không mở (invoice trước có thể để lại
        // focus state xấu → F6 miss)
        let dlg = match Locator::attach("Nhập danh sách hàng từ file Excel") {
            Ok(d) => d,
            Err(e) => {
                use crate::models::{ui_log, LogLevel};
                ui_log(LogLevel::Warn, format!(
                    "[import_hang/v268] Dialog không mở lần 1 ({}), retry F6", e));
                thread::sleep(Duration::from_millis(500));
                // Patch 37.51: Clear popup bằng rule (ClickYes cho "Dữ liệu đã thay đổi")
                // TRƯỚC khi ESC — nếu không, ESC = Cancel sẽ giữ popup lại.
                let _ = dialog::handle_all_popups(&self.uia, 2000);
                let _ = send_key(VK_ESCAPE); // fallback cho popup không match rule
                thread::sleep(Duration::from_millis(200));
                self.focus_danh_sach_hang_grid(form)?;
                thread::sleep(Duration::from_millis(400));
                let _ = dialog::handle_all_popups(&self.uia, 1500);
                self.press_f6()?;
                thread::sleep(Duration::from_millis(1500));
                let _ = dialog::handle_all_popups(&self.uia, 1500);
                Locator::attach("Nhập danh sách hàng từ file Excel")?
            }
        };

        // Patch 37.49: Click "Chọn file EXCEL..." bằng cách quét từ UIA ROOT
        // (không scope vào dialog — fix lỗi "Không tìm thấy button" dù nút có thật).
        // Giữ dlg để dùng cho các bước sau (set sheet, header, Thực hiện, Đóng).
        if !self.click_choose_file_from_root(&["Chọn file EXCEL", "Chọn file Excel"], Some(VK_E), 8000) {
            return Err(anyhow!("Không click được nút 'Chọn file EXCEL...' (quét từ root 8s + Alt+E)"));
        }
        // Patch 37.63.45: sleep(1200) → poll OS file dialog 80ms × ~40 = max 3s.
        // Dialog Windows Open thường xuất hiện 200-500ms. Tiết kiệm ~800ms/invoice.
        if wait_file_dialog_hwnd(3000).is_none() {
            ui_log(LogLevel::Warn, "[import_hang/v268] OS file dialog không mở sau 3s — tiếp tục dùng type_file_path (có thể fail)");
        }

        // OS file dialog: nhập đường dẫn (dùng chung helper, không phụ thuộc version ECUS)
        self.type_file_path_in_open_dialog(xlsx_path)?;
        // Patch 37.63.45: sleep(1300) → poll re-attach import dialog 80ms × ~25 = max 2s.
        // Sau khi OS dialog đóng + VB6 load file list, import dialog sẵn sàng < 600ms.
        // Tiết kiệm ~700ms/invoice.
        let dlg2 = wait_attach("Nhập danh sách hàng từ file Excel", 2000)
            .unwrap_or(dlg);

        // Patch 37.50: Sau khi OS file dialog đóng (type_file_path_in_open_dialog), focus
        // có thể vẫn trên nút "Chọn file EXCEL..." (nút được activate bởi Alt+E). Nếu gõ
        // BLIND thì ký tự SPACE trong "Import Ecus" sẽ activate lại nút → OS file dialog
        // mở lại → kẹt pipeline. Vì vậy:
        //   - set_sheet_combobox_v268 và set_header_row_edit_v268 đã rewrite để LUÔN
        //     mouse-click vào vùng combobox/edit TRƯỚC khi gõ (set focus rõ ràng).
        //   - Nếu cả 2 trả false → KHÔNG gõ BLIND fallback trong hàm này nữa.
        //   - Thêm safety: trước khi gọi mỗi function, nếu phát hiện OS file dialog đang
        //     mở bất thường (do Alt+E còn phát huy tác dụng, ví dụ) → ESC đóng + re-attach.

        // Safety check #1: đảm bảo không có OS file dialog nào đang mở trước khi set sheet.
        if let Some(h) = find_file_dialog_hwnd() {
            ui_log(LogLevel::Warn, format!(
                "[import_hang/v268] OS file dialog còn mở (hwnd={:#x}) trước khi set sheet → ESC đóng",
                h));
            let _ = send_key(VK_ESCAPE);
            thread::sleep(Duration::from_millis(600));
        }

        // Set "Chọn tên sheet:" combo = "Import Ecus"
        ui_log_info("[import_hang/v268] Set Chọn tên sheet = 'Import Ecus'");
        let sheet_ok = self.set_sheet_combobox_v268(&dlg2, "Import Ecus");
        if !sheet_ok {
            ui_log(LogLevel::Warn,
                "[import_hang/v268] set_sheet_combobox_v268 trả false (đã chạy mọi fallback geometric). \
                 Bỏ qua gõ BLIND để tránh bug mở lại OS dialog");
        }
        // Patch 37.50: KHÔNG press_tab tự động nữa — set_sheet_combobox_v268 đã Enter để
        // commit value; press_tab có thể di focus ra "Chọn file EXCEL..." button.
        thread::sleep(Duration::from_millis(300));

        // Safety check #2: nếu sheet typing lỡ mở lại OS dialog, ESC đóng trước khi set header.
        if let Some(h) = find_file_dialog_hwnd() {
            ui_log(LogLevel::Warn, format!(
                "[import_hang/v268] OS file dialog mở lại (hwnd={:#x}) SAU set sheet → ESC đóng + continue",
                h));
            let _ = send_key(VK_ESCAPE);
            thread::sleep(Duration::from_millis(600));
            // Re-attach dialog sau khi ESC
            if let Ok(d) = Locator::attach("Nhập danh sách hàng từ file Excel") {
                // Shadow dlg2 bằng assignment không được (immutable) — dùng biến mới cho header.
                ui_log_info("[import_hang/v268] Re-attached dialog sau ESC OS dialog");
                drop(d); // dùng dlg2 cũ, Locator mới chỉ để verify dialog còn mở
            }
        }

        // Set "Hàng đầu tiên trên File Excel:" = "6"
        ui_log_info("[import_hang/v268] Set Hàng đầu tiên trên File Excel = '6'");
        let header_ok = self.set_header_row_edit_v268(&dlg2, "6");
        if !header_ok {
            ui_log(LogLevel::Warn,
                "[import_hang/v268] set_header_row_edit_v268 trả false (đã chạy mọi fallback). \
                 Bỏ qua gõ BLIND để tránh mở lại OS dialog");
        }
        thread::sleep(Duration::from_millis(300));

        // Safety check #3: trước khi click Thực hiện, đảm bảo không có OS dialog che.
        if let Some(h) = find_file_dialog_hwnd() {
            ui_log(LogLevel::Warn, format!(
                "[import_hang/v268] OS file dialog mở bất thường (hwnd={:#x}) trước Thực hiện → ESC đóng",
                h));
            let _ = send_key(VK_ESCAPE);
            thread::sleep(Duration::from_millis(600));
        }

        // Click "Thực hiện" (v268 đổi tên nút từ "Ghi")
        self.check_stopped()?;
        ui_log_info("[import_hang/v268] Click 'Thực hiện'");
        let mut submitted = false;
        if let Ok(btn) = dlg2.find_button_by_name("Thực hiện") {
            if let Ok(r) = btn.get_bounding_rectangle() {
                let cx = (r.get_left() + r.get_right()) / 2;
                let cy = (r.get_top() + r.get_bottom()) / 2;
                mouse_click_abs(cx, cy);
                submitted = true;
            }
        }
        if !submitted {
            ui_log(LogLevel::Warn, "[import_hang/v268] Không tìm/click được 'Thực hiện', fallback Enter");
            self.press_enter()?;
        }

        // Patch 37.45: v268 popup "Đã nhập xong" có nút OK → click rồi mới đóng dialog.
        // Patch 37.63.45: sleep(2000) → sleep(400) + handle_post_action_popup bản thân
        // đã poll 100ms cho OK popup (xem wait_and_click_ok_popup). GemBox parse xlsx
        // mất ~15-20s không giảm được, nhưng sleep cứng 2s trước khi poll là dư.
        thread::sleep(Duration::from_millis(400));
        let _ = self.handle_post_action_popup(20_000)?;

        // Click "Đóng"
        let dlg_close = Locator::attach("Nhập danh sách hàng từ file Excel").ok();
        let close_btn = dlg_close.as_ref()
            .and_then(|d| d.find_button_by_name("Đóng").ok())
            .or_else(|| dlg2.find_button_by_name("Đóng").ok());
        if let Some(btn) = close_btn {
            if let Ok(r) = btn.get_bounding_rectangle() {
                mouse_click_abs(
                    (r.get_left() + r.get_right()) / 2,
                    (r.get_top() + r.get_bottom()) / 2,
                );
            } else {
                let _ = Locator::invoke(&btn);
            }
        }
        Ok(())
    }

    /// v268: Set combo "Chọn tên sheet:" — tương tự v264 nhưng pane name khác.
    ///
    /// Patch 37.52: Thêm Approach -1 (INVOKE LIST ITEM TỪ ROOT) chạy ĐẦU TIÊN.
    /// Phát hiện qua Accessibility Insights (user gửi 22/12): dialog v268 có UIA tree
    ///   window 'Nhập danh sách hàng từ file Excel'
    ///     └─ group 'Thông số'
    ///         └─ combo box 'Chọn tên sheet:' (ControlType=ComboBox, Name="Chọn tên sheet:")
    ///            └─ list 'Chọn tên sheet:'
    ///                ├─ list item 'master'
    ///                ├─ list item 'Import Ecus'   ← Invoke pattern có sẵn → select
    ///                └─ ...
    /// BUG CHÍNH: `dlg.form.find_all(TreeScope::Descendants, ...)` trả về 0 elements
    /// (log 18:07:05 "tìm được 0 ComboBox"). dlg.form không search descendant được.
    /// WORKAROUND: Search từ UIA ROOT (toàn desktop), tìm ListItem Name="Import Ecus"
    /// rồi Invoke — bỏ qua hoàn toàn dlg.form, không cần click/focus, không mở dropdown.
    ///
    /// Patch 37.50: REWRITE — MỖI approach phải tự CLICK vào vùng combobox
    /// TRƯỚC khi gõ. Lý do: sau Alt+E (AccessKey của "Chọn file EXCEL..."),
    /// focus bị ghim trên nút đó; nếu gõ BLIND thì ký tự SPACE trong "Import Ecus"
    /// sẽ activate nút → OS file dialog mở lại → kẹt pipeline (bug user báo 22/12).
    /// Phải return true (và focus đúng combobox) thì import_hang_v268 mới an toàn.
    ///
    /// Patch 37.51: THÊM Approach 0 (ENUMERATION) — enumerate tất cả
    /// ControlType.ComboBox descendants của dialog, chọn combo đầu (sheet combo).
    /// Giữ lại làm fallback nhưng ở v268 hiện tại dlg.form.find_all trả 0 → fallback.
    fn set_sheet_combobox_v268(&self, dlg: &Locator, value: &str) -> bool {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        use uiautomation::controls::ControlType;
        use uiautomation::types::{TreeScope, UIProperty};
        use uiautomation::variants::Variant;

        // ── Approach -1 (Patch 37.53): Tìm Group 'Thông số' từ ROOT → find ComboBox CHILD ──
        //
        // Dựa trên log 18:21:33 user gửi 22/12: `Group 'Thông số' có 1 Edit children` ✓
        // → cùng pattern này hoạt động cho ComboBox (Group có cả Edit header và ComboBox sheet).
        //
        // User workaround (gửi 22/12 18:22): "select vào field input Chọn tên sheet: rồi gửi
        // phím V (mũi tên xuống) để chuyển đến sheet Import Ecus là xong".
        //
        // Flow (an toàn, deterministic):
        //   1. Click vào vùng edit của ComboBox (lấy rect từ UIA).
        //   2. Thử ValuePattern set_value trước (clean nhất, nếu combo editable).
        //   3. Fallback keyboard: Click → VK_DOWN (từ "master" default → "Import Ecus") → Enter.
        //
        // Lý do ListItem Invoke từ ROOT fail: ListItems chỉ expose trong UIA tree khi
        // dropdown ĐANG MỞ. Ảnh 3 user gửi (Inspect) có dropdown mở nên thấy; code chưa mở
        // dropdown nên find_first không ra. Workaround keyboard không cần mở dropdown qua UIA.
        if let Ok(uia) = uiautomation::UIAutomation::new() {
            if let Ok(root) = uia.get_root_element() {
                let g_cond_type = uia.create_property_condition(
                    UIProperty::ControlType,
                    Variant::from(ControlType::Group as i32),
                    None,
                );
                let g_cond_name = uia.create_property_condition(
                    UIProperty::Name,
                    Variant::from("Thông số"),
                    None,
                );
                if let (Ok(gct), Ok(gcn)) = (g_cond_type, g_cond_name) {
                    if let Ok(g_cond) = uia.create_and_condition(gct, gcn) {
                        if let Ok(group) = root.find_first(TreeScope::Descendants, &g_cond) {
                            // Find ComboBox children/descendants của group 'Thông số'
                            let cb_cond = uia.create_property_condition(
                                UIProperty::ControlType,
                                Variant::from(ControlType::ComboBox as i32),
                                None,
                            );
                            if let Ok(cc) = cb_cond {
                                let mut combos = group.find_all(TreeScope::Children, &cc)
                                    .unwrap_or_default();
                                if combos.is_empty() {
                                    // Fallback Descendants nếu Children scope miss
                                    if let Ok(cc2) = uia.create_property_condition(
                                        UIProperty::ControlType,
                                        Variant::from(ControlType::ComboBox as i32),
                                        None,
                                    ) {
                                        combos = group.find_all(TreeScope::Descendants, &cc2)
                                            .unwrap_or_default();
                                    }
                                }
                                ui_log_info(format!(
                                    "[sheet/v268] Group 'Thông số' có {} ComboBox", combos.len()));
                                if let Some(combo) = combos.first() {
                                    // Patch 37.55: BUG USER BÁO 22/12 18:47:
                                    //   - Ảnh 3: sheet visual = "Import Ecus" ✓
                                    //   - Ảnh 4-5: Thực hiện chạy → form LƯU là "master" → popup error
                                    //   - Nguyên nhân: VK_DOWN đổi display OK nhưng VB6 chưa commit vào
                                    //     internal state (cần LostFocus event). VK_RETURN sau đó có thể
                                    //     bị default button "Thực hiện" nuốt → chưa commit đã nhấn Thực hiện.
                                    //
                                    // FIX: 3 lớp để ĐẢM BẢO commit:
                                    //   Try 1: Mở dropdown bằng F4 → ListItem xuất hiện trong UIA tree
                                    //          → Invoke ListItem "Import Ecus" qua UIA (clean UIA selection,
                                    //          fire đủ event cho VB6 commit).
                                    //   Try 2: Click + VK_DOWN + VK_TAB (Tab TRIGGER LostFocus → commit,
                                    //          KHÔNG dùng Enter — Enter bị Thực hiện nuốt).
                                    //   Try 3: ValuePattern set_value (VB6 có false-success, chạy cuối).

                                    if let Ok(r) = combo.get_bounding_rectangle() {
                                        let click_x = r.get_left() + 15;
                                        let click_y = (r.get_top() + r.get_bottom()) / 2;

                                        // ── Try 1: Click + F4 (mở dropdown) + UIA Invoke ListItem ──
                                        mouse_click_abs(click_x, click_y);
                                        thread::sleep(Duration::from_millis(250));
                                        let _ = send_key(VK_F4);  // open dropdown — now ListItems in UIA tree
                                        thread::sleep(Duration::from_millis(500));  // chờ dropdown populate

                                        if let Ok(uia2) = uiautomation::UIAutomation::new() {
                                            if let Ok(root2) = uia2.get_root_element() {
                                                let li_ct = uia2.create_property_condition(
                                                    UIProperty::ControlType,
                                                    Variant::from(ControlType::ListItem as i32),
                                                    None,
                                                );
                                                let li_name = uia2.create_property_condition(
                                                    UIProperty::Name,
                                                    Variant::from(value),
                                                    None,
                                                );
                                                if let (Ok(lct), Ok(lcn)) = (li_ct, li_name) {
                                                    if let Ok(li_cond) = uia2.create_and_condition(lct, lcn) {
                                                        if let Ok(item) = root2.find_first(TreeScope::Descendants, &li_cond) {
                                                            if Locator::invoke(&item).is_ok() {
                                                                thread::sleep(Duration::from_millis(300));
                                                                // Tab để trigger LostFocus (kép), bảo đảm VB6 commit
                                                                let _ = send_key(VK_TAB);
                                                                thread::sleep(Duration::from_millis(200));
                                                                ui_log_info(format!(
                                                                    "[sheet/v268] Set '{}' qua F4 open + ListItem UIA Invoke + Tab commit",
                                                                    value));
                                                                return true;
                                                            }
                                                        }
                                                    }
                                                }
                                            }
                                        }

                                        // Dropdown có thể còn mở (Invoke fail) → Esc đóng để Try 2 clean
                                        let _ = send_key(VK_ESCAPE);
                                        thread::sleep(Duration::from_millis(200));

                                        // ── Try 2: Click + VK_DOWN + VK_TAB (Tab commit, KHÔNG Enter) ──
                                        mouse_click_abs(click_x, click_y);
                                        thread::sleep(Duration::from_millis(300));
                                        // VK_DOWN: "master" default → "Import Ecus" (item thứ 2)
                                        let _ = send_key(VK_DOWN);
                                        thread::sleep(Duration::from_millis(250));
                                        // Tab (KHÔNG Enter): trigger LostFocus → VB6 commit value.
                                        // Enter bị default button "Thực hiện" nuốt → chưa commit đã nhấn Thực hiện.
                                        let _ = send_key(VK_TAB);
                                        thread::sleep(Duration::from_millis(250));

                                        // Verify qua ValuePattern get_value — nếu vẫn "master" thì retry 1 lần
                                        let cur = Locator::get_value(combo).unwrap_or_default();
                                        if cur.contains(value) {
                                            ui_log_info(format!(
                                                "[sheet/v268] Set '{}' qua Click+Down+Tab (verify OK: current='{}')",
                                                value, cur));
                                            return true;
                                        }
                                        ui_log(LogLevel::Warn, format!(
                                            "[sheet/v268] Click+Down+Tab fail — verify = '{}' (muốn '{}'). Thử Try 3 ValuePattern.",
                                            cur, value));

                                        // ── Try 3 (cuối): ValuePattern set_value (VB6 có false-success risk) ──
                                        if Locator::set_value(combo, value).is_ok() {
                                            thread::sleep(Duration::from_millis(200));
                                            let _ = send_key(VK_TAB);  // Tab commit sau set_value
                                            thread::sleep(Duration::from_millis(200));
                                            let cur2 = Locator::get_value(combo).unwrap_or_default();
                                            ui_log_info(format!(
                                                "[sheet/v268] Set '{}' qua ValuePattern+Tab (verify='{}')",
                                                value, cur2));
                                            return cur2.contains(value);
                                        }
                                    }
                                }
                            }
                        } else {
                            ui_log(LogLevel::Warn,
                                "[sheet/v268] Không tìm thấy Group Name='Thông số' từ ROOT");
                        }
                    }
                }
            }
        }

        // Helper: click vào rect r (tại tọa độ cx,cy tùy chọn), Ctrl+A, Delete, gõ value, Enter chọn item.
        let click_and_type = |cx: i32, cy: i32, tag: &str| -> bool {
            mouse_click_abs(cx, cy);
            thread::sleep(Duration::from_millis(200));
            let _ = send_ctrl_a();
            thread::sleep(Duration::from_millis(40));
            let _ = send_key(VK_DELETE);
            thread::sleep(Duration::from_millis(40));
            for ch in value.chars() { let _ = send_char(ch); }
            thread::sleep(Duration::from_millis(100));
            let _ = send_key(VK_RETURN);
            thread::sleep(Duration::from_millis(150));
            ui_log_info(format!("[sheet/v268] Set '{}' qua {} click ({},{})", value, tag, cx, cy));
            true
        };

        // ── Approach 0 (Patch 37.51): ENUMERATION — tìm TẤT CẢ ComboBox trong dialog,
        //    pick first (sheet combo thường là combo duy nhất trong Import dialog).
        //    KHÔNG dựa vào Name → không bị phá bởi VB6 UIA tree thiếu Name trên label.
        if let Ok(cond) = dlg.uia.create_property_condition(
            UIProperty::ControlType,
            Variant::from(ControlType::ComboBox as i32),
            None,
        ) {
            if let Ok(combos) = dlg.form.find_all(TreeScope::Descendants, &cond) {
                // Sort theo (y, x) để lấy combo TOP-LEFT nhất (thường là sheet combo)
                let mut with_rect: Vec<(i32, i32, uiautomation::UIElement)> = combos.into_iter()
                    .filter_map(|c| c.get_bounding_rectangle().ok().map(|r|
                        (r.get_top(), r.get_left(), c)))
                    .collect();
                with_rect.sort_by_key(|(y, x, _)| (*y, *x));
                ui_log_info(format!(
                    "[sheet/v268] Enumeration: tìm được {} ComboBox trong dialog", with_rect.len()));
                if let Some((_, _, combo)) = with_rect.first() {
                    if let Ok(r) = combo.get_bounding_rectangle() {
                        // Click vào vùng edit (bên trái nút arrow — chừa ~20px cho arrow)
                        let click_x = r.get_left() + 20;
                        let click_y = (r.get_top() + r.get_bottom()) / 2;
                        return click_and_type(click_x, click_y, "ENUM ComboBox[0]");
                    }
                }
            }
        }

        // ── Approach 1: pane_name + Open button → invoke dropdown + chọn item theo UIA ──
        for pane_name in ["Chọn tên sheet:", "Chọn tên sheet"] {
            if let Ok(btn) = dlg.find_button_in_pane(pane_name, "Open") {
                let _ = Locator::invoke(&btn);
                thread::sleep(Duration::from_millis(300));
                if let Ok(item) = dlg.find_by_name_exact(value) {
                    if Locator::invoke(&item).is_ok() {
                        ui_log_info(format!("[sheet/v268] Chọn item '{}' qua dropdown (pane '{}')",
                            value, pane_name));
                        return true;
                    }
                }
                // Dropdown đã mở nhưng item không tìm thấy → ESC đóng, click vùng edit bên trái arrow, gõ
                let _ = send_key(VK_ESCAPE);
                thread::sleep(Duration::from_millis(200));
                if let Ok(r) = btn.get_bounding_rectangle() {
                    let edit_x = r.get_left() - 25;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(edit_x, cy, "pane-open-btn → edit-left");
                }
            }
        }

        // ── Approach 2: find_edit_in_pane ──
        for pane_name in ["Chọn tên sheet:", "Chọn tên sheet"] {
            if let Ok(edit) = dlg.find_edit_in_pane(pane_name) {
                if let Ok(r) = edit.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(cx, cy, &format!("edit_in_pane '{}'", pane_name));
                }
            }
        }

        // ── Approach 3: find_combobox_sibling_of_label (v264 strategy) ──
        for label_name in ["Chọn tên sheet:", "Chọn tên sheet"] {
            if let Ok(combo) = dlg.find_combobox_sibling_of_label(label_name, 0) {
                if let Ok(r) = combo.get_bounding_rectangle() {
                    // Click vào vùng edit (bên trái nút arrow — chừa ~20px cho arrow bên phải)
                    let click_x = r.get_left() + 20;
                    let click_y = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(click_x, click_y,
                        &format!("combobox_sibling '{}'", label_name));
                }
            }
        }

        // ── Approach 4: find_combobox_sibling_contains ──
        if let Ok(combo) = dlg.find_combobox_sibling_contains("Chọn tên sheet", 0) {
            if let Ok(r) = combo.get_bounding_rectangle() {
                let click_x = r.get_left() + 20;
                let click_y = (r.get_top() + r.get_bottom()) / 2;
                return click_and_type(click_x, click_y, "combobox_sibling_contains");
            }
        }

        // ── Approach 5 (GEOMETRIC fallback): tìm label + click bên phải ──
        if let Ok(label) = dlg.find_label_contains("Chọn tên sheet") {
            if let Ok(r) = label.get_bounding_rectangle() {
                let click_x = r.get_right() + 40;
                let click_y = (r.get_top() + r.get_bottom()) / 2;
                ui_log(LogLevel::Warn, format!(
                    "[sheet/v268] Dùng geometric fallback: label rect=({},{},{},{})",
                    r.get_left(), r.get_top(), r.get_right(), r.get_bottom()));
                return click_and_type(click_x, click_y, "label-right");
            }
        }

        ui_log(LogLevel::Warn,
            "[sheet/v268] TẤT CẢ approach fail — không tìm được combobox");
        false
    }

    /// v268: Set edit "Hàng đầu tiên trên File Excel:"
    ///
    /// Patch 37.52: Thêm Approach -1 (TÌM QUA GROUP 'Thông số' TỪ ROOT).
    /// Inspect (ảnh 2 user gửi 22/12) cho thấy:
    ///   group 'Thông số' có children gồm 1 Edit RỖNG NAME (header row edit) với
    ///   BoundingRect l=1333,t=344,r=1385,b=364 (width=52, height=20).
    /// Group 'Thông số' có Name chính xác "Thông số" → tìm được từ root bằng Group+Name,
    /// rồi enumerate Edit children → chỉ có 1 Edit (header edit).
    /// BUG CHÍNH giống sheet: dlg.form.find_all trả 0 → không search descendant được.
    /// WORKAROUND: Search từ UIA ROOT.
    ///
    /// Patch 37.50: REWRITE — MỖI approach phải tự CLICK vào edit TRƯỚC khi gõ
    /// (cùng lý do với set_sheet_combobox_v268 — tránh gõ BLIND dẫn tới SPACE
    /// activate nút "Chọn file EXCEL..." và mở lại OS file dialog).
    fn set_header_row_edit_v268(&self, dlg: &Locator, value: &str) -> bool {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        use uiautomation::controls::ControlType;
        use uiautomation::types::{TreeScope, UIProperty};
        use uiautomation::variants::Variant;
        let label = "Hàng đầu tiên trên File Excel:";

        let click_and_type = |cx: i32, cy: i32, tag: &str| -> bool {
            mouse_click_abs(cx, cy);
            thread::sleep(Duration::from_millis(150));
            let _ = send_ctrl_a();
            thread::sleep(Duration::from_millis(40));
            let _ = send_key(VK_DELETE);
            thread::sleep(Duration::from_millis(40));
            for ch in value.chars() { let _ = send_char(ch); }
            thread::sleep(Duration::from_millis(80));
            ui_log_info(format!("[header/v268] Set '{}' qua {} click ({},{})", value, tag, cx, cy));
            true
        };

        // ── Approach -1 (Patch 37.52): Tìm Group 'Thông số' từ ROOT → enumerate Edit children ──
        if let Ok(uia) = uiautomation::UIAutomation::new() {
            if let Ok(root) = uia.get_root_element() {
                let cond_type = uia.create_property_condition(
                    UIProperty::ControlType,
                    Variant::from(ControlType::Group as i32),
                    None,
                );
                let cond_name = uia.create_property_condition(
                    UIProperty::Name,
                    Variant::from("Thông số"),
                    None,
                );
                if let (Ok(ct), Ok(cn)) = (cond_type, cond_name) {
                    if let Ok(cond) = uia.create_and_condition(ct, cn) {
                        if let Ok(group) = root.find_first(TreeScope::Descendants, &cond) {
                            // Enumerate Edit CHILDREN của group (chỉ 1 Edit = header row)
                            let edit_cond = uia.create_property_condition(
                                UIProperty::ControlType,
                                Variant::from(ControlType::Edit as i32),
                                None,
                            );
                            if let Ok(ec) = edit_cond {
                                if let Ok(edits) = group.find_all(TreeScope::Children, &ec) {
                                    ui_log_info(format!(
                                        "[header/v268] Group 'Thông số' có {} Edit children", edits.len()));
                                    if let Some(edit) = edits.first() {
                                        if let Ok(r) = edit.get_bounding_rectangle() {
                                            let cx = (r.get_left() + r.get_right()) / 2;
                                            let cy = (r.get_top() + r.get_bottom()) / 2;
                                            return click_and_type(cx, cy, "ROOT Group 'Thông số' Edit[0]");
                                        }
                                    }
                                }
                                // Fallback: Descendants (nếu Children scope không bắt được)
                                if let Ok(ec2) = uia.create_property_condition(
                                    UIProperty::ControlType,
                                    Variant::from(ControlType::Edit as i32),
                                    None,
                                ) {
                                    if let Ok(edits2) = group.find_all(TreeScope::Descendants, &ec2) {
                                        ui_log_info(format!(
                                            "[header/v268] Group 'Thông số' descendants có {} Edit", edits2.len()));
                                        if let Some(edit) = edits2.first() {
                                            if let Ok(r) = edit.get_bounding_rectangle() {
                                                let cx = (r.get_left() + r.get_right()) / 2;
                                                let cy = (r.get_top() + r.get_bottom()) / 2;
                                                return click_and_type(cx, cy, "ROOT Group 'Thông số' Edit[desc 0]");
                                            }
                                        }
                                    }
                                }
                            }
                        } else {
                            ui_log(LogLevel::Warn,
                                "[header/v268] Không tìm thấy Group Name='Thông số' từ ROOT");
                        }
                    }
                }
            }
        }

        // ── Approach -0.5 (Patch 37.52): Tìm text label 'Hàng đầu tiên trên File Excel:' từ ROOT ──
        // Inspect cho thấy label này là Text element. Tìm nó → lấy rect → click bên phải 20px
        // (giữa label right edge và file-font-chữ checkbox).
        if let Ok(uia) = uiautomation::UIAutomation::new() {
            if let Ok(root) = uia.get_root_element() {
                let cond_type = uia.create_property_condition(
                    UIProperty::ControlType,
                    Variant::from(ControlType::Text as i32),
                    None,
                );
                let cond_name = uia.create_property_condition(
                    UIProperty::Name,
                    Variant::from(label),
                    None,
                );
                if let (Ok(ct), Ok(cn)) = (cond_type, cond_name) {
                    if let Ok(cond) = uia.create_and_condition(ct, cn) {
                        if let Ok(text_label) = root.find_first(TreeScope::Descendants, &cond) {
                            if let Ok(r) = text_label.get_bounding_rectangle() {
                                // Edit nằm phía dưới label (theo Inspect ảnh 2: label ở trên,
                                // edit ở dưới trong cùng group) HOẶC bên phải tùy layout.
                                // Thử click bên phải trước: label_right + 40px
                                let click_x = r.get_right() + 40;
                                let click_y = (r.get_top() + r.get_bottom()) / 2;
                                ui_log_info(format!(
                                    "[header/v268] Text label rect=({},{},{},{}) click phải",
                                    r.get_left(), r.get_top(), r.get_right(), r.get_bottom()));
                                return click_and_type(click_x, click_y, "ROOT Text label 'Hàng đầu...' right");
                            }
                        }
                    }
                }
            }
        }

        // ── Approach 0 (Patch 37.51): ENUMERATION — tìm TẤT CẢ Edit, filter theo width,
        //    pick edit NHỎ với x lớn nhất (= header row, bên phải sheet combo).
        //    Không dựa vào Name → robust khi VB6 UIA thiếu Name trên label.
        if let Ok(cond) = dlg.uia.create_property_condition(
            UIProperty::ControlType,
            Variant::from(ControlType::Edit as i32),
            None,
        ) {
            if let Ok(edits) = dlg.form.find_all(TreeScope::Descendants, &cond) {
                // Collect (y, x, width, element). Skip rect invalid (0-size, hidden grid editors).
                let rows: Vec<(i32, i32, i32, uiautomation::UIElement)> = edits.into_iter()
                    .filter_map(|e| {
                        let r = e.get_bounding_rectangle().ok()?;
                        let w = r.get_right() - r.get_left();
                        let h = r.get_bottom() - r.get_top();
                        if w <= 0 || h <= 0 || w < 10 { return None; } // ignore invisible
                        Some((r.get_top(), r.get_left(), w, e))
                    })
                    .collect();
                ui_log_info(format!(
                    "[header/v268] Enumeration: {} Edit visible trong dialog", rows.len()));
                // Filter edit NHỎ (không phải file path): width < 150
                let small_edits: Vec<_> = rows.iter()
                    .filter(|(_, _, w, _)| *w < 150)
                    .cloned()
                    .collect();
                // Trong các small edit, pick cái có X LỚN NHẤT (header nằm bên phải sheet combo).
                // Nếu chỉ có 1 small edit, đó chính là header.
                if let Some((y, x, w, el)) = small_edits.iter()
                    .max_by_key(|(_, x, _, _)| *x)
                {
                    ui_log_info(format!(
                        "[header/v268] Enumeration pick: y={},x={},w={}", y, x, w));
                    if let Ok(r) = el.get_bounding_rectangle() {
                        let cx = (r.get_left() + r.get_right()) / 2;
                        let cy = (r.get_top() + r.get_bottom()) / 2;
                        return click_and_type(cx, cy, "ENUM Edit small rightmost");
                    }
                }
                // Nếu không có small edit nào (file path là edit duy nhất), có thể header
                // chưa render hoặc nằm trong control khác → thử pick Edit THỨ 2 bất kỳ.
                let mut sorted = rows;
                sorted.sort_by_key(|(y, x, _, _)| (*y, *x));
                if sorted.len() >= 2 {
                    let (y, x, w, el) = &sorted[1];
                    ui_log_info(format!(
                        "[header/v268] Enumeration fallback — Edit[1] y={},x={},w={}", y, x, w));
                    if let Ok(r) = el.get_bounding_rectangle() {
                        let cx = (r.get_left() + r.get_right()) / 2;
                        let cy = (r.get_top() + r.get_bottom()) / 2;
                        return click_and_type(cx, cy, "ENUM Edit[1] fallback");
                    }
                }
            }
        }

        // ── Approach 1: find_edit_by_name ──
        for name in [label, "Hàng đầu tiên trên File Excel"] {
            if let Ok(el) = dlg.find_edit_by_name(name) {
                if let Ok(r) = el.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(cx, cy, &format!("find_edit_by_name '{}'", name));
                }
            }
        }

        // ── Approach 2: find_edit_after_label (exact) ──
        for n in 0..3 {
            if let Ok(el) = dlg.find_edit_after_label(label, n) {
                if let Ok(r) = el.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(cx, cy,
                        &format!("find_edit_after_label n={}", n));
                }
            }
        }

        // ── Approach 3: find_edit_after_label_contains (fuzzy, không colon) ──
        for n in 0..3 {
            if let Ok(el) = dlg.find_edit_after_label_contains("Hàng đầu tiên trên File Excel", n) {
                if let Ok(r) = el.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(cx, cy,
                        &format!("find_edit_after_label_contains n={}", n));
                }
            }
        }

        // ── Approach 4: find_edit_in_pane ──
        for pane_name in [label, "Hàng đầu tiên trên File Excel"] {
            if let Ok(el) = dlg.find_edit_in_pane(pane_name) {
                if let Ok(r) = el.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(cx, cy,
                        &format!("find_edit_in_pane '{}'", pane_name));
                }
            }
        }

        // ── Approach 5: find_edit_sibling_of_label ──
        if let Ok(el) = dlg.find_edit_sibling_of_label(label, 0) {
            if let Ok(r) = el.get_bounding_rectangle() {
                let cx = (r.get_left() + r.get_right()) / 2;
                let cy = (r.get_top() + r.get_bottom()) / 2;
                return click_and_type(cx, cy, "find_edit_sibling_of_label");
            }
        }

        // ── Approach 6 (GEOMETRIC fallback): tìm label + click bên phải ──
        if let Ok(label_el) = dlg.find_label_contains("Hàng đầu tiên trên File Excel") {
            if let Ok(r) = label_el.get_bounding_rectangle() {
                let click_x = r.get_right() + 20;
                let click_y = (r.get_top() + r.get_bottom()) / 2;
                ui_log(LogLevel::Warn, format!(
                    "[header/v268] Dùng geometric fallback: label rect=({},{},{},{})",
                    r.get_left(), r.get_top(), r.get_right(), r.get_bottom()));
                return click_and_type(click_x, click_y, "label-right");
            }
        }

        ui_log(LogLevel::Warn,
            "[header/v268] TẤT CẢ approach fail — không tìm được edit");
        false
    }

    /// Patch 37.44 — v6.0.264 (code gốc).
    fn import_hang_v264(&self, form: &Locator, xlsx_path: &Path) -> Result<()> {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        self.check_stopped()?; // Patch 37.30: dừng trước khi mở file dialog

        // Patch 37.57: giữ legacy focus grid cho v264 (không đụng v268).
        // Patch 37.61: giảm sleep đệm + poll attach + batched typing — tiết kiệm ~5-6s/invoice.
        ui_log_info("[import_hang/v264] Click vào vùng grid trước khi F6");
        self.focus_danh_sach_hang_grid_v264_legacy(form)?;
        thread::sleep(Duration::from_millis(250)); // Patch 37.61: 400→250

        ui_log_info("[import_hang/v264] Gửi F6");
        self.press_f6()?;
        // Patch 37.61: Poll attach dialog thay cho sleep cứng 900ms.
        // F6 mở dialog Import trong vài trăm ms → attach ngay khi có, max wait 3s.
        let dlg = wait_attach("Nhập danh mục hàng từ tập tin", 3000)?;

        // Patch 37.54: v264 UIA attach scope đúng dialog → find_button_by_name "Chọn tập tin..." work OK.
        // UIA Invoke trên nút này block (mở OS file dialog modal). Dùng mouse click.
        let btn_choose = dlg.find_button_by_name("Chọn tập tin...")?;
        match btn_choose.get_bounding_rectangle() {
            Ok(r) => {
                let cx = (r.get_left() + r.get_right()) / 2;
                let cy = (r.get_top() + r.get_bottom()) / 2;
                ui_log_info(format!(
                    "[import_hang] Mouse click 'Chọn tập tin...' tại ({},{})", cx, cy));
                mouse_click_abs(cx, cy);
            }
            Err(e) => {
                ui_log(LogLevel::Warn,
                    format!("[import_hang] Không lấy được rect btn_choose ({}), fallback UIA invoke", e));
                Locator::invoke(&btn_choose)?;
            }
        }
        // Patch 37.61: không sleep cứng 1200ms ở đây — type_file_path_in_open_dialog_fast
        // tự poll file dialog HWND bên trong.

        // Patch 37.61: dùng FAST version (SendInput batch + poll).
        // Giảm time type path 130 chars từ ~1.3s xuống ~50ms.
        self.type_file_path_in_open_dialog_fast(xlsx_path)?;
        // Patch 37.61: Poll re-attach dialog thay cho sleep cứng 1300ms.
        // Sau file load, dialog Import quay lại; file xlsx template ~1MB → load ~0.5-1.5s.
        let dlg2 = match wait_attach("Nhập danh mục hàng từ tập tin", 3000) {
            Ok(d) => d,
            Err(e) => {
                ui_log(LogLevel::Warn,
                    format!("[import_hang] Re-attach dlg fail ({}), dùng dlg cũ", e));
                return self.fill_import_fields_fallback(&dlg);
            }
        };

        ui_log_info("[import_hang] Set Sheet chứa dữ liệu = 'Import Ecus'");
        let sheet_set = self.set_sheet_combobox(&dlg2, "Import Ecus");
        if !sheet_set {
            ui_log(LogLevel::Warn,
                "[import_hang] UIA fail → fallback keyboard: gõ 'Import Ecus' vào focus");
            let _ = send_ctrl_a();
            let _ = send_key(VK_DELETE);
            let _ = send_text_batched("Import Ecus"); // Patch 37.61: batched
        }
        let _ = self.press_tab();
        thread::sleep(Duration::from_millis(200)); // Patch 37.61: 400→200

        ui_log_info("[import_hang] Set Hàng đầu chứa dữ liệu = '6'");
        // Re-attach bằng poll để chắc chắn dialog còn (max 1s vì dialog chắc chắn đang mở).
        let dlg_for_header = wait_attach("Nhập danh mục hàng từ tập tin", 1000)
            .unwrap_or_else(|e| {
                ui_log(LogLevel::Warn, format!("[import_hang] Re-attach cho header fail ({}), dùng dlg2", e));
                Locator::attach("Nhập danh mục hàng từ tập tin")
                    .or_else(|_| Locator::attach("Nhập danh mục hàng"))
                    .unwrap_or_else(|_| {
                        panic!("[import_hang] Không re-attach được dialog cho header edit")
                    })
            });

        let header_set = self.set_header_row_edit(&dlg_for_header, "6");
        if !header_set {
            ui_log(LogLevel::Warn,
                "[import_hang] Hàng đầu: tất cả UIA strategy fail. Dump elements chứa 'Hàng đầu':");
            self.dump_labels_containing(&dlg_for_header, "hàng đầu");
            self.dump_labels_containing(&dlg_for_header, "hang dau");

            ui_log(LogLevel::Warn,
                "[import_hang] Fallback: tìm label geometry → click + type '6'");
            let clicked = self.click_edit_right_of_label(&dlg_for_header, "Hàng đầu chứa dữ liệu");
            if clicked {
                thread::sleep(Duration::from_millis(150)); // Patch 37.61: 200→150
                let _ = send_ctrl_a();
                let _ = send_key(VK_DELETE);
                let _ = send_char('6');
            } else {
                ui_log(LogLevel::Warn,
                    "[import_hang] Geometry fallback cũng fail → Tab + gõ '6'");
                let _ = self.press_tab();
                thread::sleep(Duration::from_millis(100)); // Patch 37.61: 150→100
                let _ = send_ctrl_a();
                let _ = send_key(VK_DELETE);
                let _ = send_char('6');
            }
        }
        let _ = self.press_tab();
        thread::sleep(Duration::from_millis(150)); // Patch 37.61: 300→150

        // Patch 37.11: Click Ghi qua MOUSE CLICK (UIA Invoke block 60s).
        self.check_stopped()?;
        ui_log_info("[import_hang] Click Ghi để import (mouse click)");
        let mut ghi_clicked = false;
        if let Ok(btn_ghi) = dlg2.find_button_by_name("Ghi") {
            if let Ok(r) = btn_ghi.get_bounding_rectangle() {
                let cx = (r.get_left() + r.get_right()) / 2;
                let cy = (r.get_top() + r.get_bottom()) / 2;
                ui_log_info(format!("[import_hang] Mouse click Ghi tại ({},{})", cx, cy));
                mouse_click_abs(cx, cy);
                ghi_clicked = true;
            }
        }
        if !ghi_clicked {
            if let Ok(btn_ghi) = dlg.find_button_by_name("Ghi") {
                if let Ok(r) = btn_ghi.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    mouse_click_abs(cx, cy);
                    ghi_clicked = true;
                }
            }
        }
        if !ghi_clicked {
            ui_log(LogLevel::Warn, "[import_hang] Không tìm/click được Ghi, fallback Enter");
            self.press_enter()?;
        }

        // Patch 37.61: giảm sleep chờ popup 2000→800ms (handle_all_popups tự chờ 20s).
        thread::sleep(Duration::from_millis(800));
        let _ = dialog::handle_all_popups(&self.uia, 20_000)?;

        // Click Đóng (re-attach để tránh stale)
        let dlg_close = Locator::attach("Nhập danh mục hàng từ tập tin").ok();
        let close_btn = dlg_close.as_ref()
            .and_then(|d| d.find_button_by_name("Đóng").ok())
            .or_else(|| dlg2.find_button_by_name("Đóng").ok())
            .or_else(|| dlg.find_button_by_name("Đóng").ok());
        if let Some(btn) = close_btn {
            if let Ok(r) = btn.get_bounding_rectangle() {
                mouse_click_abs(
                    (r.get_left() + r.get_right()) / 2,
                    (r.get_top() + r.get_bottom()) / 2,
                );
            } else {
                let _ = Locator::invoke(&btn);
            }
        }
        Ok(())
    }

    /// Patch 37.3: Set ComboBox "Sheet chứa dữ liệu" = value. Trả true nếu thành công.
    /// Thử: ComboBox fuzzy → ComboBox exact → Edit fuzzy → Edit exact.
    /// Mỗi variant: set_value qua ValuePattern, fail thì keyboard typing.
    /// Patch 37.6: Set "Sheet chứa dữ liệu" theo đúng UIA tree thực.
    /// Theo Accessibility Insights: pane 'Sheet chứa dữ liệu:' có children [edit '', button 'Open'].
    /// Chiến lược:
    ///   1. pane_exact('Sheet chứa dữ liệu:') → find Edit child
    ///   2. pane_contains('Sheet chứa dữ liệu') → find Edit child
    ///   3. Legacy combo/edit sibling fallback
    fn set_sheet_combobox(&self, dlg: &Locator, value: &str) -> bool {
        use crate::models::{ui_log, LogLevel, ui_log_info};

        // ---- Approach 1: Click dropdown button "Open" trong pane, chọn item ----
        let dropdown_panes = [
            ("pane_exact", "Sheet chứa dữ liệu:"),
            ("pane_no_colon", "Sheet chứa dữ liệu"),
        ];
        for (label, pane_name) in dropdown_panes {
            // Tìm button "Open" trong pane
            let btn_res = if label == "pane_exact" {
                dlg.find_button_in_pane(pane_name, "Open")
            } else {
                dlg.find_button_in_pane_contains(pane_name, "Open")
            };
            match btn_res {
                Ok(btn) => {
                    ui_log_info(format!("[sheet] Found dropdown button via {}", label));
                    // Click dropdown button bằng Invoke
                    if let Err(e) = Locator::invoke(&btn) {
                        ui_log(LogLevel::Warn, format!("[sheet] Invoke dropdown fail: {}, try click", e));
                        // Fallback: click tọa độ
                        if let Ok(r) = get_rect(&btn) {
                            let cx = r.x + r.w / 2;
                            let cy = r.y + r.h / 2;
                            mouse_click_abs(cx, cy);
                        }
                    }
                    thread::sleep(Duration::from_millis(400));

                    // Patch 37.29: BỎ select_dropdown_item (quét cả desktop Descendants
                    // ~6s nhưng Invoke trên VB6 ListItem không thực sự select → hầu như
                    // luôn fail). Gõ keyboard thẳng — vốn đã là path hoạt động.
                    ui_log_info("[sheet] Dropdown mở → gõ keyboard chọn item");
                    for ch in value.chars() { let _ = send_char(ch); }
                    thread::sleep(Duration::from_millis(100));
                    let _ = send_key(VK_RETURN);
                    thread::sleep(Duration::from_millis(200));
                    return true;
                }
                Err(e) => {
                    ui_log(LogLevel::Warn, format!("[sheet] dropdown {} fail: {}", label, e));
                }
            }
        }

        // ---- Approach 2 (fallback cũ): ValuePattern + keyboard typing ----
        ui_log_info("[sheet] Dropdown approach failed, fallback to edit typing");
        let edit_attempts = [
            ("pane_exact+edit_child", 0),
            ("pane_contains+edit_child", 1),
            ("combo_contains", 2),
            ("combo_exact", 3),
            ("edit_after_contains", 4),
        ];
        for (name, kind) in edit_attempts {
            let res = match kind {
                0 => dlg.find_edit_in_pane("Sheet chứa dữ liệu:"),
                1 => dlg.find_edit_in_pane_contains("Sheet chứa dữ liệu"),
                2 => dlg.find_combobox_sibling_contains("Sheet chứa dữ liệu", 0),
                3 => dlg.find_combobox_sibling_of_label("Sheet chứa dữ liệu:", 0),
                _ => dlg.find_edit_after_label_contains("Sheet chứa dữ liệu", 0),
            };
            match res {
                Ok(el) => {
                    ui_log_info(format!("[sheet] edit matched via {}", name));
                    let _ = el.set_focus();
                    thread::sleep(Duration::from_millis(200));
                    // Keyboard typing trực tiếp (không dùng ValuePattern vì VB6 false success)
                    let _ = send_ctrl_a();
                    let _ = send_key(VK_DELETE);
                    thread::sleep(Duration::from_millis(50));
                    for ch in value.chars() { let _ = send_char(ch); }
                    thread::sleep(Duration::from_millis(150));
                    // Tab để commit LostFocus
                    let _ = send_key(VK_TAB);
                    thread::sleep(Duration::from_millis(100));
                    return true;
                }
                Err(e) => {
                    ui_log(LogLevel::Warn, format!("[sheet] {} fail: {}", name, e));
                }
            }
        }
        false
    }

    /// Patch 37.14: Chọn item trong dropdown list đang mở.
    /// Scan tất cả descendants của dialog tìm ListItem hoặc element có Name = value.
    fn select_dropdown_item(&self, _dlg: &Locator, value: &str) -> bool {
        use crate::models::ui_log_info;
        use uiautomation::types::TreeScope;
        // Tìm ListItem có Name match — scan từ root vì VB6 dropdown là popup window riêng
        if let Ok(uia) = uiautomation::UIAutomation::new() {
            if let Ok(root) = uia.get_root_element() {
                if let Ok(cond) = uia.create_true_condition() {
                    if let Ok(all) = root.find_all(TreeScope::Descendants, &cond) {
                        for el in all {
                            if let Ok(name) = el.get_name() {
                                if name.trim() == value.trim() {
                                    ui_log_info(format!("[sheet] Found dropdown item '{}', clicking", name));
                                    // Thử Invoke qua Locator
                                    if Locator::invoke(&el).is_ok() {
                                        return true;
                                    }
                                    // Fallback: click tọa độ
                                    if let Ok(r) = get_rect(&el) {
                                        let cx = r.x + r.w / 2;
                                        let cy = r.y + r.h / 2;
                                        mouse_click_abs(cx, cy);
                                        return true;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        false
    }

    /// Patch 37.6: Set "Hàng đầu chứa dữ liệu" = value.
    /// Theo UIA Inspect: Edit CÓ Name = "Hàng đầu chứa dữ liệu:" → find trực tiếp.
    /// Patch 37.10: ValuePattern "false success" trên VB6 → luôn fallback keyboard
    /// sau set_value, verify bằng get_value. Nếu vẫn trống → keyboard typing.
    fn set_header_row_edit(&self, dlg: &Locator, value: &str) -> bool {
        use crate::models::{ui_log, LogLevel, ui_log_info};
        let attempts = [
            ("edit_by_name_exact", 0),
            ("edit_by_name_no_colon", 1),
            ("pane_exact", 2),
            ("pane_contains", 3),
            ("edit_after_contains", 4),
            ("edit_after_exact", 5),
        ];
        for (name, kind) in attempts {
            let res = match kind {
                0 => dlg.find_edit_by_name("Hàng đầu chứa dữ liệu:"),
                1 => dlg.find_edit_by_name("Hàng đầu chứa dữ liệu"),
                2 => dlg.find_edit_in_pane("Hàng đầu chứa dữ liệu:"),
                3 => dlg.find_edit_in_pane_contains("Hàng đầu chứa dữ liệu"),
                4 => dlg.find_edit_after_label_contains("Hàng đầu chứa dữ liệu", 0),
                _ => dlg.find_edit_after_label("Hàng đầu chứa dữ liệu:", 0),
            };
            match res {
                Ok(el) => {
                    ui_log_info(format!("[header] matched via {}", name));
                    let _ = el.set_focus();
                    thread::sleep(Duration::from_millis(200));

                    // Thử ValuePattern trước
                    let mut written = false;
                    if Locator::set_value(&el, value).is_ok() {
                        // Verify: đọc lại giá trị — VB6 "false success" trả OK nhưng field trống
                        thread::sleep(Duration::from_millis(100));
                        let cur = Locator::get_value(&el).unwrap_or_default();
                        if cur.contains(value) {
                            ui_log_info(format!("[header] ValuePattern OK, verify = '{}'", cur));
                            written = true;
                        } else {
                            ui_log(LogLevel::Warn,
                                format!("[header] ValuePattern 'false success': set OK nhưng read = '{}', fallback keyboard", cur));
                        }
                    }

                    if !written {
                        // Keyboard typing — click vào element trước để chắc chắn focus
                        if let Ok(r) = el.get_bounding_rectangle() {
                            let cx = (r.get_left() + r.get_right()) / 2;
                            let cy = (r.get_top() + r.get_bottom()) / 2;
                            mouse_click_abs(cx, cy);
                            thread::sleep(Duration::from_millis(150));
                        }
                        let _ = send_ctrl_a();
                        thread::sleep(Duration::from_millis(50));
                        let _ = send_key(VK_DELETE);
                        thread::sleep(Duration::from_millis(50));
                        for ch in value.chars() { let _ = send_char(ch); }
                        thread::sleep(Duration::from_millis(100));
                        ui_log_info(format!("[header] keyboard typed '{}'", value));
                    }
                    return true;
                }
                Err(e) => {
                    ui_log(LogLevel::Warn, format!("[header] {} fail: {}", name, e));
                }
            }
        }
        false
    }

    /// Patch 37.3: Fallback cho fill_import_fields khi re-attach dlg fail.
    /// Chỉ dùng dlg cũ, cùng logic nhưng không có dlg2.
    fn fill_import_fields_fallback(&self, dlg: &Locator) -> Result<()> {
        use crate::models::{ui_log, LogLevel, ui_log_info};
        ui_log_info("[import_hang] Fallback: dùng dlg cũ (có thể stale)");
        let sheet_set = self.set_sheet_combobox(dlg, "Import Ecus");
        if !sheet_set {
            let _ = send_ctrl_a();
            let _ = send_key(VK_DELETE);
            for ch in "Import Ecus".chars() { let _ = send_char(ch); }
        }
        // Tab commit Sheet value
        let _ = self.press_tab();
        thread::sleep(Duration::from_millis(400));
        let header_set = self.set_header_row_edit(dlg, "6");
        if !header_set {
            let _ = self.press_tab();
            thread::sleep(Duration::from_millis(150));
            let _ = send_ctrl_a();
            let _ = send_key(VK_DELETE);
            let _ = send_char('6');
        }
        // Tab commit Hàng đầu value
        let _ = self.press_tab();
        thread::sleep(Duration::from_millis(300));
        // Mouse click Ghi (không UIA Invoke)
        let mut ghi_ok = false;
        if let Ok(btn_ghi) = dlg.find_button_by_name("Ghi") {
            if let Ok(r) = btn_ghi.get_bounding_rectangle() {
                mouse_click_abs((r.get_left()+r.get_right())/2, (r.get_top()+r.get_bottom())/2);
                ghi_ok = true;
            }
        }
        if !ghi_ok {
            ui_log(LogLevel::Warn, "[import_hang] fallback: không find Ghi rect, Enter");
            self.press_enter()?;
        }
        thread::sleep(Duration::from_millis(2000));
        let _ = dialog::handle_all_popups(&self.uia, 20_000)?;
        if let Ok(close_btn) = dlg.find_button_by_name("Đóng") {
            if let Ok(r) = close_btn.get_bounding_rectangle() {
                mouse_click_abs((r.get_left()+r.get_right())/2, (r.get_top()+r.get_bottom())/2);
            } else {
                let _ = Locator::invoke(&close_btn);
            }
        }
        Ok(())
    }

    /// Patch 37.9: File dialog foreground + Ctrl+L (reliable).
    ///
    /// Root cause Patch 37.7: dialog file picker không ở foreground khi Ctrl+L bắn tới
    /// → hotkey đi vào ECUS5 main hoặc tool, không đi vào file dialog. Folder path
    /// typing đi vào ô sai → file dialog giữ nguyên default path (last-used) → Enter
    /// pick file từ folder CŨ (invoice khác). Cross-pollution bug.
    ///
    /// Giải pháp: dùng Win32 EnumWindows + SendMessageTimeout để tìm HWND của file
    /// dialog, SetForegroundWindow force nó foreground, THEN Ctrl+L. Giờ Ctrl+L
    /// CHẮC CHẮN đi vào file dialog.
    ///
    /// Flow:
    ///   1. Chờ file dialog mở
    ///   2. Find HWND của file dialog (title contains "Chọn tập tin" / "Open" / "Mở")
    ///   3. SetForegroundWindow + BringWindowToTop
    ///   4. Ctrl+L → focus address bar
    ///   5. Ctrl+A + Delete + type folder + Enter navigate
    ///   6. Re-attach dialog, find file name edit, type file name, Enter
    fn type_file_path_in_open_dialog(&self, path: &Path) -> Result<()> {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        ui_log_info(format!("[open_dialog] Gõ path: {}", path.display()));
        thread::sleep(Duration::from_millis(1200));  // chờ dialog mở xong

        let folder = path.parent()
            .ok_or_else(|| anyhow!("Path không có parent folder: {}", path.display()))?;
        let file_name = path.file_name()
            .ok_or_else(|| anyhow!("Path không có file name: {}", path.display()))?
            .to_string_lossy()
            .to_string();
        let folder_str = folder.to_string_lossy().to_string();

        // ─── Step 1-3: Find file dialog HWND + bring to foreground ───
        let dlg_hwnd = find_file_dialog_hwnd();
        if let Some(hwnd_raw) = dlg_hwnd {
            ui_log_info(format!("[open_dialog] Step 1: Tìm được file dialog HWND={:#x}", hwnd_raw));
            bring_hwnd_foreground(hwnd_raw);
            thread::sleep(Duration::from_millis(250));
        } else {
            ui_log(LogLevel::Warn,
                "[open_dialog] KHÔNG tìm được file dialog HWND — Ctrl+L có thể miss".to_string());
        }

        // ─── Step 4: Ctrl+L → focus address bar ───
        ui_log_info("[open_dialog] Step 4: Ctrl+L focus address bar");
        send_ctrl_l()?;
        thread::sleep(Duration::from_millis(300));

        // ─── Step 5: Ctrl+A + Delete + type folder + Enter ───
        send_ctrl_a()?;
        thread::sleep(Duration::from_millis(50));
        send_key(VK_DELETE)?;
        thread::sleep(Duration::from_millis(50));
        ui_log_info(format!("[open_dialog] Step 5: gõ folder = {}", folder_str));
        for ch in folder_str.chars() {
            send_char(ch)?;
        }
        thread::sleep(Duration::from_millis(250));

        ui_log_info("[open_dialog] Enter navigate");
        self.press_enter()?;
        thread::sleep(Duration::from_millis(900));  // Patch 37.31: cắt bớt (attach bên dưới tự chờ)

        // ─── Step 6-7: Re-bring foreground + find file name edit + type + Enter ───
        // Sau navigate, foreground state có thể đổi — bring lại
        if let Some(hwnd_raw) = find_file_dialog_hwnd() {
            bring_hwnd_foreground(hwnd_raw);
            thread::sleep(Duration::from_millis(200));
        }

        let dlg2 = Locator::attach("Chọn tập tin")
            .or_else(|_| Locator::attach("Open"))
            .or_else(|_| Locator::attach("Mở"))
            .ok();

        let edit = dlg2.as_ref().and_then(|fo| {
            fo.find_edit_after_label("Tên tệp:", 0)
                .or_else(|_| fo.find_edit_after_label("Tên tập tin:", 0))
                .or_else(|_| fo.find_edit_after_label("File name:", 0))
                .or_else(|_| fo.find_edit_after_label("File &name:", 0))
                .ok()
        });

        if let Some(edit) = edit {
            ui_log_info(format!("[open_dialog] Step 6: focus file name edit, gõ CHỈ '{}'", file_name));
            edit.set_focus()?;
            thread::sleep(Duration::from_millis(200));
            send_ctrl_a()?;
            thread::sleep(Duration::from_millis(50));
            send_key(VK_DELETE)?;
            thread::sleep(Duration::from_millis(50));
            for ch in file_name.chars() {
                send_char(ch)?;
            }
            thread::sleep(Duration::from_millis(300));
        } else {
            ui_log(LogLevel::Warn, "[open_dialog] Không tìm thấy file name edit, fallback Tab + gõ");
            self.press_tab()?;
            thread::sleep(Duration::from_millis(200));
            for ch in file_name.chars() {
                send_char(ch)?;
            }
            thread::sleep(Duration::from_millis(300));
        }

        ui_log_info("[open_dialog] Step 7: Enter mở file");
        self.press_enter()?;
        Ok(())
    }

    /// Patch 37.61: FAST version của type_file_path_in_open_dialog — dùng cho v264 only.
    /// Khác với bản gốc:
    ///   - `send_text_batched` thay cho loop `send_char` × 10ms → tiết kiệm ~1.3s cho path dài
    ///   - `wait_file_dialog_hwnd` poll thay cho sleep cứng 1200ms
    ///   - `wait_attach` poll dialog sau navigate thay cho sleep cứng 900ms
    ///   - Các sleep đệm nhỏ giảm ~50%
    /// v268 vẫn gọi hàm gốc type_file_path_in_open_dialog, không bị ảnh hưởng.
    fn type_file_path_in_open_dialog_fast(&self, path: &Path) -> Result<()> {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        ui_log_info(format!("[open_dialog/fast] Gõ path: {}", path.display()));

        let folder = path.parent()
            .ok_or_else(|| anyhow!("Path không có parent folder: {}", path.display()))?;
        let file_name = path.file_name()
            .ok_or_else(|| anyhow!("Path không có file name: {}", path.display()))?
            .to_string_lossy()
            .to_string();
        let folder_str = folder.to_string_lossy().to_string();

        // ─── Step 1-3: Poll file dialog HWND (tối đa 1500ms) + foreground ───
        if let Some(hwnd_raw) = wait_file_dialog_hwnd(1500) {
            ui_log_info(format!("[open_dialog/fast] Step 1: HWND={:#x}", hwnd_raw));
            bring_hwnd_foreground(hwnd_raw);
            thread::sleep(Duration::from_millis(150));
        } else {
            ui_log(LogLevel::Warn,
                "[open_dialog/fast] KHÔNG tìm được file dialog HWND trong 1.5s — Ctrl+L có thể miss".to_string());
        }

        // ─── Step 4: Ctrl+L → focus address bar ───
        send_ctrl_l()?;
        thread::sleep(Duration::from_millis(150));

        // ─── Step 5: Ctrl+A + Delete + BATCHED type folder + Enter ───
        send_ctrl_a()?;
        thread::sleep(Duration::from_millis(30));
        send_key(VK_DELETE)?;
        thread::sleep(Duration::from_millis(30));
        send_text_batched(&folder_str)?;

        ui_log_info("[open_dialog/fast] Enter navigate");
        self.press_enter()?;
        // Poll dialog để xác nhận navigate xong (tối đa 1500ms)
        let _ = wait_file_dialog_hwnd(1500);

        // ─── Step 6-7: Re-bring foreground + find file name edit + BATCHED type + Enter ───
        if let Some(hwnd_raw) = find_file_dialog_hwnd() {
            bring_hwnd_foreground(hwnd_raw);
            thread::sleep(Duration::from_millis(120));
        }

        let dlg2 = Locator::attach("Chọn tập tin")
            .or_else(|_| Locator::attach("Open"))
            .or_else(|_| Locator::attach("Mở"))
            .ok();

        let edit = dlg2.as_ref().and_then(|fo| {
            fo.find_edit_after_label("Tên tệp:", 0)
                .or_else(|_| fo.find_edit_after_label("Tên tập tin:", 0))
                .or_else(|_| fo.find_edit_after_label("File name:", 0))
                .or_else(|_| fo.find_edit_after_label("File &name:", 0))
                .ok()
        });

        if let Some(edit) = edit {
            ui_log_info(format!("[open_dialog/fast] Step 6: focus file name edit, gõ '{}'", file_name));
            edit.set_focus()?;
            thread::sleep(Duration::from_millis(120));
            send_ctrl_a()?;
            thread::sleep(Duration::from_millis(30));
            send_key(VK_DELETE)?;
            thread::sleep(Duration::from_millis(30));
            send_text_batched(&file_name)?;
        } else {
            ui_log(LogLevel::Warn, "[open_dialog/fast] Không tìm thấy file name edit, fallback Tab + gõ");
            self.press_tab()?;
            thread::sleep(Duration::from_millis(120));
            send_text_batched(&file_name)?;
        }

        ui_log_info("[open_dialog/fast] Step 7: Enter mở file");
        self.press_enter()?;
        Ok(())
    }

    // Patch 37.40: Check stop TRƯỚC mọi key send để user cancel có hiệu lực giữa
    // các setter, không phải chờ hết nhóm field.
    fn press_tab(&self) -> Result<()> { self.check_stopped()?; send_key(VK_TAB) }
    fn press_enter(&self) -> Result<()> { self.check_stopped()?; send_key(VK_RETURN) }
    fn press_f2(&self) -> Result<()> { self.check_stopped()?; send_key(VK_F2) }
    fn press_f6(&self) -> Result<()> { self.check_stopped()?; send_key(VK_F6) }

    fn send_text(&self, text: &str) -> Result<()> {
        // Patch 37.40: Check stop trước loop + sau mỗi 10 ký tự (địa chỉ dài ~80 chars)
        self.check_stopped()?;
        for (i, ch) in text.chars().enumerate() {
            if i > 0 && i % 10 == 0 { self.check_stopped()?; }
            send_char(ch)?;
        }
        Ok(())
    }
}

fn attach_form_with_retry(title_contains: &str) -> Result<Locator> {
    // Patch 37.63.45: Trước đây sleep(500ms) × 10 = max 5s nhưng LUÔN sleep 500ms
    // trước attempt đầu → form mở nhanh (300ms) vẫn phải chờ 500ms → lãng phí.
    // Giờ poll 80ms × 100 = max 8s, exit ngay khi form sẵn sàng. Tiết kiệm ~400ms/invoice
    // × 5 invoice = ~2s/JOB (×2 vì open_eda + open_ida mỗi khi switchFlow).
    let deadline = std::time::Instant::now() + Duration::from_millis(8000);
    // Attempt NGAY lập tức trước khi sleep — nếu form mở sẵn do action trước (vd. menu
    // click xử lý trong < 80ms) thì return luôn. Dùng luôn kết quả này để khởi tạo last_err
    // (tránh gán None thừa không bao giờ đọc tới).
    let mut last_err: Option<anyhow::Error> = match Locator::attach(title_contains) {
        Ok(loc) => return Ok(loc),
        Err(e) => Some(e),
    };
    while std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(80));
        match Locator::attach(title_contains) {
            Ok(loc) => return Ok(loc),
            Err(e) => last_err = Some(e),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("Không attach được form {} sau 8s", title_contains)))
}

fn ensure_window_maximized(form: &Locator) -> Result<()> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{IsZoomed, ShowWindow, SW_MAXIMIZE};
    let hwnd_raw = form.native_hwnd()
        .ok_or_else(|| anyhow!("Không lấy được HWND của form để check maximize"))?;
    let hwnd = HWND(hwnd_raw);
    unsafe {
        if !IsZoomed(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            // Patch 37.63.46: 400→150ms. SW_MAXIMIZE là OS call tức thì;
            // 150ms đủ để WM_SIZE propagate + VB6 reflow layout basics.
            thread::sleep(Duration::from_millis(150));
        }
    }
    Ok(())
}

use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, MOUSEINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
};

const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_F2: u16 = 0x71;
const VK_F6: u16 = 0x75;
const VK_E: u16 = 0x45; // Patch 37.49: Alt+E = AccessKey nút "Chọn file EXCEL..." (v268)
const VK_I: u16 = 0x49; // Phase #11: Alt+I = AccessKey nút "In TK" (fallback khi find by name fail)
const VK_ESCAPE: u16 = 0x1B;
const VK_MENU: u16 = 0x12;
const VK_T: u16 = 0x54;
#[allow(dead_code)] const VK_C: u16 = 0x43;  // Patch 37.18: Alt+C để đóng form
const VK_F4: u16 = 0x73;                      // Patch 37.43: Alt+F4 fallback close form
const VK_CONTROL: u16 = 0x11;
const VK_END: u16 = 0x23;
const VK_NEXT: u16 = 0x22;
const VK_HOME: u16 = 0x24;   // Patch 37.19: Home → scroll form lên đầu
const VK_PRIOR: u16 = 0x21;  // Patch 37.19: Page Up
const VK_A: u16 = 0x41;
const VK_L: u16 = 0x4C;
const VK_DELETE: u16 = 0x2E;
const VK_DOWN: u16 = 0x28;   // Patch 37.53: Arrow Down — chọn item tiếp theo trong dropdown

/// Patch 37.10: Block keyboard+mouse input từ user khi tool đang thao tác.
/// BlockInput(TRUE) chặn tất cả physical input (keyboard + mouse) nhưng KHÔNG chặn
/// SendInput programmatic → tool vẫn gõ được, user không can thiệp.
/// Yêu cầu: process phải có quyền UIPI (thường OK khi chạy as admin hoặc cùng privilege).
/// Luôn gọi unblock_user_input() khi xong (kể cả khi panic — dùng Drop guard).
fn block_user_input() {
    use windows::Win32::UI::Input::KeyboardAndMouse::BlockInput;
    use crate::models::ui_log_info;
    unsafe {
        match BlockInput(true) {
            Ok(()) => {
                ui_log_info("[block_input] Đã block keyboard+mouse user".to_string());
            }
            Err(e) => {
                use crate::models::{ui_log, LogLevel};
                ui_log(LogLevel::Warn,
                    format!("[block_input] BlockInput(true) fail ({}). Có thể thiếu admin rights", e));
            }
        }
    }
}

fn unblock_user_input() {
    use windows::Win32::UI::Input::KeyboardAndMouse::BlockInput;
    use crate::models::ui_log_info;
    unsafe {
        let _ = BlockInput(false);
        ui_log_info("[block_input] Đã unblock keyboard+mouse user".to_string());
    }
}

/// RAII guard: auto unblock khi drop (kể cả panic).
struct InputBlockGuard;
impl InputBlockGuard {
    fn new() -> Self {
        block_user_input();
        Self
    }
}
impl Drop for InputBlockGuard {
    fn drop(&mut self) {
        unblock_user_input();
    }
}

fn mouse_click_abs(x: i32, y: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN);
        let sh = GetSystemMetrics(SM_CYSCREEN);
        if sw <= 0 || sh <= 0 { return; }
        let nx = (x as i64 * 65535 / sw as i64) as i32;
        let ny = (y as i64 * 65535 / sh as i64) as i32;
        let mk = |flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT {
                dx: nx, dy: ny, mouseData: 0,
                dwFlags: flags, time: 0, dwExtraInfo: 0,
            }},
        };
        let inputs = [
            mk(MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE),
            mk(MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_LEFTDOWN),
            mk(MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_LEFTUP),
        ];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

/// Patch 37.22: Kéo-thả chuột (nhấn giữ trái → di → thả) theo toạ độ màn hình tuyệt đối.
/// Dùng để kéo thumb của scrollbar lên đỉnh trong 1 thao tác.
/// Di chuyển theo nhiều bước nhỏ để control nhận diện được drag (không "nhảy cóc").
fn mouse_drag_abs(x_from: i32, y_from: i32, x_to: i32, y_to: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    if sw <= 0 || sh <= 0 { return; }

    // Gửi 1 mouse event tại (x,y) với flags cho trước (toạ độ normalize 0..65535).
    let send = |x: i32, y: i32, flags| {
        let nx = (x as i64 * 65535 / sw as i64) as i32;
        let ny = (y as i64 * 65535 / sh as i64) as i32;
        let inp = [INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT {
                dx: nx, dy: ny, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: 0,
            }},
        }];
        unsafe { SendInput(&inp, std::mem::size_of::<INPUT>() as i32); }
    };

    // 1. Về điểm bắt đầu rồi nhấn giữ chuột trái trên thumb
    send(x_from, y_from, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE);
    thread::sleep(Duration::from_millis(60));
    send(x_from, y_from, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_LEFTDOWN);
    thread::sleep(Duration::from_millis(150));

    // 2. Kéo lên theo 25 bước nhỏ
    let steps = 25;
    for i in 1..=steps {
        let x = x_from + (x_to - x_from) * i / steps;
        let y = y_from + (y_to - y_from) * i / steps;
        send(x, y, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE);
        thread::sleep(Duration::from_millis(20));
    }

    // 3. Giữ 1 nhịp ở đỉnh rồi thả
    thread::sleep(Duration::from_millis(100));
    send(x_to, y_to, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE);
    send(x_to, y_to, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_LEFTUP);
}

fn send_alt_combo(vk: u16) -> Result<()> {
    unsafe {
        let mk = |v: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(v), wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0, dwExtraInfo: 0,
            }},
        };
        let inputs = [mk(VK_MENU, false), mk(vk, false), mk(vk, true), mk(VK_MENU, true)];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
    thread::sleep(Duration::from_millis(80));
    Ok(())
}

fn send_ctrl_end() -> Result<()> {
    unsafe {
        let mk = |v: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(v), wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0, dwExtraInfo: 0,
            }},
        };
        let inputs = [mk(VK_CONTROL, false), mk(VK_END, false), mk(VK_END, true), mk(VK_CONTROL, true)];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
    Ok(())
}

/// Patch 37.19: Ctrl+Home → scroll container form về đầu (ngược với send_ctrl_end).
fn send_ctrl_home() -> Result<()> {
    unsafe {
        let mk = |v: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(v), wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0, dwExtraInfo: 0,
            }},
        };
        let inputs = [mk(VK_CONTROL, false), mk(VK_HOME, false), mk(VK_HOME, true), mk(VK_CONTROL, true)];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
    Ok(())
}

fn send_ctrl_a() -> Result<()> {
    unsafe {
        let mk = |v: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(v), wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0, dwExtraInfo: 0,
            }},
        };
        let inputs = [mk(VK_CONTROL, false), mk(VK_A, false), mk(VK_A, true), mk(VK_CONTROL, true)];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
    Ok(())
}

/// Ctrl+L — focus address bar của Windows file dialog (standard Explorer shortcut).
/// Dùng trong type_file_path_in_open_dialog để tránh phải locate breadcrumb qua UIA
/// (breadcrumb là ToolBar với nhiều button, khó find exact).
/// Patch 37.9: Tìm HWND của file dialog hiện đang mở.
/// Dùng EnumWindows + SendMessageTimeout (không block) để lọc top-level windows
/// theo title. Title match: "Chọn tập tin" (VN) / "Open" (EN) / "Mở" (VN alt).
fn find_file_dialog_hwnd() -> Option<isize> {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE, FALSE, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, SendMessageTimeoutW,
        WM_GETTEXT, WM_GETTEXTLENGTH, SMTO_ABORTIFHUNG, SMTO_BLOCK,
    };

    static FOUND: AtomicIsize = AtomicIsize::new(0);
    FOUND.store(0, Ordering::SeqCst);

    unsafe extern "system" fn cb(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        let mut len_result: usize = 0;
        let len_ok = unsafe {
            SendMessageTimeoutW(
                hwnd, WM_GETTEXTLENGTH, WPARAM(0), LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK, 150,
                Some(&mut len_result as *mut usize),
            )
        };
        if len_ok.0 == 0 || len_result == 0 { return TRUE; }
        let cap = (len_result + 1).min(256);
        let mut buf = vec![0u16; cap];
        let mut read_result: usize = 0;
        let read_ok = unsafe {
            SendMessageTimeoutW(
                hwnd, WM_GETTEXT, WPARAM(cap), LPARAM(buf.as_mut_ptr() as isize),
                SMTO_ABORTIFHUNG | SMTO_BLOCK, 150,
                Some(&mut read_result as *mut usize),
            )
        };
        if read_ok.0 == 0 { return TRUE; }
        let n = read_result.min(cap);
        let title = String::from_utf16_lossy(&buf[..n]);
        // Match title of file open dialog
        let matches = title.contains("Chọn tập tin")
            || title == "Open"
            || title.starts_with("Open ")
            || title == "Mở"
            || title.starts_with("Mở ");
        if matches {
            FOUND.store(hwnd.0, Ordering::SeqCst);
            return FALSE;  // stop enum
        }
        TRUE
    }

    unsafe { let _ = EnumWindows(Some(cb), LPARAM(0)); }
    let val = FOUND.load(Ordering::SeqCst);
    if val != 0 { Some(val) } else { None }
}

/// Patch 37.18: Tìm HWND của cửa sổ ECUS5-VNACCS main (để bring foreground trước khi click menu).
/// Match title chứa "ECUS5" hoặc "ECUS5-VNACCS".
fn find_ecus5_main_hwnd() -> Option<isize> {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE, FALSE, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, SendMessageTimeoutW,
        WM_GETTEXT, WM_GETTEXTLENGTH, SMTO_ABORTIFHUNG, SMTO_BLOCK,
    };

    static FOUND: AtomicIsize = AtomicIsize::new(0);
    FOUND.store(0, Ordering::SeqCst);

    unsafe extern "system" fn cb(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        let mut len_result: usize = 0;
        let len_ok = unsafe {
            SendMessageTimeoutW(
                hwnd, WM_GETTEXTLENGTH, WPARAM(0), LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK, 150,
                Some(&mut len_result as *mut usize),
            )
        };
        if len_ok.0 == 0 || len_result == 0 { return TRUE; }
        let cap = (len_result + 1).min(512);
        let mut buf = vec![0u16; cap];
        let mut read_result: usize = 0;
        let read_ok = unsafe {
            SendMessageTimeoutW(
                hwnd, WM_GETTEXT, WPARAM(cap), LPARAM(buf.as_mut_ptr() as isize),
                SMTO_ABORTIFHUNG | SMTO_BLOCK, 150,
                Some(&mut read_result as *mut usize),
            )
        };
        if read_ok.0 == 0 { return TRUE; }
        let n = read_result.min(cap);
        let title = String::from_utf16_lossy(&buf[..n]);
        if title.contains("ECUS5") {
            FOUND.store(hwnd.0, Ordering::SeqCst);
            return FALSE;
        }
        TRUE
    }

    unsafe { let _ = EnumWindows(Some(cb), LPARAM(0)); }
    let val = FOUND.load(Ordering::SeqCst);
    if val != 0 { Some(val) } else { None }
}

/// Phase #11: Tìm HWND top-level window có title CHỨA `needle` (case-insensitive).
/// Dùng để tìm cửa sổ Excel/WPS/LibreOffice đang mở file "ToKhaiHQ7...".
fn find_window_title_contains(needle: &str) -> Option<isize> {
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE, FALSE, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, SendMessageTimeoutW,
        WM_GETTEXT, WM_GETTEXTLENGTH, SMTO_ABORTIFHUNG, SMTO_BLOCK,
    };

    thread_local! {
        static NEEDLE: RefCell<String> = RefCell::new(String::new());
    }
    static FOUND: AtomicIsize = AtomicIsize::new(0);
    FOUND.store(0, Ordering::SeqCst);
    NEEDLE.with(|n| *n.borrow_mut() = needle.to_lowercase());

    unsafe extern "system" fn cb(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        let mut len_result: usize = 0;
        let len_ok = unsafe {
            SendMessageTimeoutW(
                hwnd, WM_GETTEXTLENGTH, WPARAM(0), LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK, 150,
                Some(&mut len_result as *mut usize),
            )
        };
        if len_ok.0 == 0 || len_result == 0 { return TRUE; }
        let cap = (len_result + 1).min(512);
        let mut buf = vec![0u16; cap];
        let mut read_result: usize = 0;
        let read_ok = unsafe {
            SendMessageTimeoutW(
                hwnd, WM_GETTEXT, WPARAM(cap), LPARAM(buf.as_mut_ptr() as isize),
                SMTO_ABORTIFHUNG | SMTO_BLOCK, 150,
                Some(&mut read_result as *mut usize),
            )
        };
        if read_ok.0 == 0 { return TRUE; }
        let n = read_result.min(cap);
        let title = String::from_utf16_lossy(&buf[..n]).to_lowercase();
        let hit = NEEDLE.with(|nd| {
            let nd = nd.borrow();
            !nd.is_empty() && title.contains(nd.as_str())
        });
        if hit {
            FOUND.store(hwnd.0, Ordering::SeqCst);
            return FALSE;
        }
        TRUE
    }

    unsafe { let _ = EnumWindows(Some(cb), LPARAM(0)); }
    let val = FOUND.load(Ordering::SeqCst);
    if val != 0 { Some(val) } else { None }
}

/// Phase #11: Gửi WM_CLOSE tới window (non-blocking — như bấm nút X top-right).
fn close_window_by_hwnd(hwnd: isize) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    unsafe {
        let _ = PostMessageW(HWND(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// Phase #11/#12/#18: Tìm file export ToKhaiHQ7N_/X_ đúng ĐUÔI cần (`want_ext`) MỚI NHẤT.
///  - NHẬP: want_ext = ".xlsx" (bản xác nhận nội dung; bỏ .xls phân luồng).
///  - XUẤT: want_ext = ".xls"  (In TK xuất chỉ ra 1 file .xls 97-2003 = bản xác nhận).
/// Lưu ý: ends_with(".xls") KHÔNG khớp ".xlsx" (4 ký tự cuối là "xlsx"), nên tách đúng.
fn find_tokhai_file(dir: &Path, prefix: &str, want_ext: &str) -> Option<std::path::PathBuf> {
    let rd = std::fs::read_dir(dir).ok()?;
    let prefix_lc = prefix.to_lowercase();
    let want_lc = want_ext.to_lowercase();
    let mut best: Option<(std::time::SystemTime, std::path::PathBuf)> = None;
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_file() { continue; }
        let name_lc = match p.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_lowercase(),
            None => continue,
        };
        if !name_lc.starts_with(&prefix_lc) { continue; }
        if !name_lc.ends_with(&want_lc) { continue; }
        let mtime = ent.metadata().and_then(|m| m.modified()).ok()
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        match &best {
            Some((bt, _)) if *bt >= mtime => {}
            _ => best = Some((mtime, p.clone())),
        }
    }
    best.map(|(_, p)| p)
}

/// Phase #12: Xóa TẤT CẢ file prefix* (cả .xls lẫn .xlsx) trong temp sau khi đã lấy.
/// Cần xóa vì mỗi lần In TK ra file TÊN GIỐNG NHAU → không xóa sẽ nhầm ở lần sau.
/// Trả về số file đã xóa.
fn delete_tokhai_temp_files(dir: &Path, prefix: &str) -> usize {
    let prefix_lc = prefix.to_lowercase();
    let rd = match std::fs::read_dir(dir) { Ok(r) => r, Err(_) => return 0 };
    let mut n = 0;
    for ent in rd.flatten() {
        let p = ent.path();
        if !p.is_file() { continue; }
        let name_lc = match p.file_name().and_then(|n| n.to_str()) {
            Some(s) => s.to_lowercase(),
            None => continue,
        };
        if !name_lc.starts_with(&prefix_lc) { continue; }
        if !(name_lc.ends_with(".xls") || name_lc.ends_with(".xlsx")) { continue; }
        if std::fs::remove_file(&p).is_ok() { n += 1; }
    }
    n
}

/// Patch 37.9: Force 1 HWND lên foreground.
/// Dùng combo SetForegroundWindow + BringWindowToTop + ShowWindow(SW_RESTORE)
/// để chắc chắn cửa sổ nhận keyboard input.
fn bring_hwnd_foreground(hwnd_raw: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, BringWindowToTop, ShowWindow, SW_RESTORE, SW_SHOW, IsIconic,
    };
    let hwnd = HWND(hwnd_raw);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }
}

fn send_ctrl_l() -> Result<()> {
    unsafe {
        let mk = |v: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(v), wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0, dwExtraInfo: 0,
            }},
        };
        let inputs = [mk(VK_CONTROL, false), mk(VK_L, false), mk(VK_L, true), mk(VK_CONTROL, true)];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
    Ok(())
}

fn send_key(vk: u16) -> Result<()> {
    unsafe {
        let down = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk), wScan: 0,
                dwFlags: KEYBD_EVENT_FLAGS(0), time: 0, dwExtraInfo: 0,
            }},
        };
        let up = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk), wScan: 0,
                dwFlags: KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0,
            }},
        };
        let inputs = [down, up];
        SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
    }
    thread::sleep(Duration::from_millis(50));
    Ok(())
}

fn send_char(ch: char) -> Result<()> {
    let utf16: Vec<u16> = ch.encode_utf16(&mut [0; 2]).to_vec();
    for code in utf16 {
        unsafe {
            let down = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0), wScan: code,
                    dwFlags: KEYEVENTF_UNICODE, time: 0, dwExtraInfo: 0,
                }},
            };
            let up = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0), wScan: code,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0,
                }},
            };
            let inputs = [down, up];
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        }
        thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

/// Patch 37.61: Fast text typing qua SendInput batch.
/// Gửi N chars trong ÍT call SendInput (chia batch 10 chars + 3ms giữa) thay vì
/// 1 call/char + 10ms sleep. Giảm thời gian type 130 chars từ ~1.3s xuống ~50ms.
/// Dùng cho type file path trong Open dialog (v264 only — không đụng v268).
fn send_text_batched(s: &str) -> Result<()> {
    const BATCH_CHARS: usize = 10;
    let mut buf: Vec<INPUT> = Vec::with_capacity(BATCH_CHARS * 4);
    let mut char_count = 0usize;
    for ch in s.chars() {
        let utf16: Vec<u16> = ch.encode_utf16(&mut [0; 2]).to_vec();
        for code in utf16 {
            buf.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0), wScan: code,
                    dwFlags: KEYEVENTF_UNICODE, time: 0, dwExtraInfo: 0,
                }},
            });
            buf.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 { ki: KEYBDINPUT {
                    wVk: VIRTUAL_KEY(0), wScan: code,
                    dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, time: 0, dwExtraInfo: 0,
                }},
            });
        }
        char_count += 1;
        if char_count % BATCH_CHARS == 0 {
            unsafe { SendInput(&buf, std::mem::size_of::<INPUT>() as i32); }
            buf.clear();
            thread::sleep(Duration::from_millis(3));
        }
    }
    if !buf.is_empty() {
        unsafe { SendInput(&buf, std::mem::size_of::<INPUT>() as i32); }
    }
    thread::sleep(Duration::from_millis(50)); // settle cuối
    Ok(())
}

/// Patch 37.61: Poll Locator::attach với interval ngắn thay vì sleep cứng.
/// Trả về dialog ngay khi attach thành công, hoặc Err sau timeout_ms.
fn wait_attach(title_contains: &str, timeout_ms: u64) -> Result<Locator> {
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    let mut last_err: Option<anyhow::Error> = None;
    while std::time::Instant::now() < deadline {
        match Locator::attach(title_contains) {
            Ok(loc) => return Ok(loc),
            Err(e) => last_err = Some(e),
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(last_err.unwrap_or_else(|| anyhow!("Attach '{}' timeout {}ms", title_contains, timeout_ms)))
}

/// Patch 37.61: Poll find_file_dialog_hwnd với interval ngắn.
/// Trả HWND ngay khi dialog mở, hoặc None sau timeout.
fn wait_file_dialog_hwnd(timeout_ms: u64) -> Option<isize> {
    let deadline = std::time::Instant::now() + Duration::from_millis(timeout_ms);
    while std::time::Instant::now() < deadline {
        if let Some(h) = find_file_dialog_hwnd() {
            return Some(h);
        }
        thread::sleep(Duration::from_millis(80));
    }
    None
}

pub fn run_export_pipeline(
    data: &AiExtractData,
    xlsx_path: &Path,
    start_step: EcusStartStep,
    final_action: FinalAction,
    stopped: Arc<AtomicBool>,
    progress: impl Fn(&str, f32),
) -> Result<EcusResult> {
    let driver = EcusDriver::new(stopped)?;
    let form = driver.open_eda()?;
    let result = driver.process_export(&form, data, xlsx_path, start_step, final_action, progress)?;
    Ok(result)
}

pub fn run_import_pipeline(
    data: &AiExtractData,
    xlsx_path: Option<&Path>,
    start_step: EcusStartStep,
    final_action: FinalAction,
    stopped: Arc<AtomicBool>,
    progress: impl Fn(&str, f32),
) -> Result<EcusResult> {
    let driver = EcusDriver::new(stopped)?;
    let form = driver.open_ida()?;
    let result = driver.process_import(&form, data, xlsx_path, start_step, final_action, progress)?;
    Ok(result)
}