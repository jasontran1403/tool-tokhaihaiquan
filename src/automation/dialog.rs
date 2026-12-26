//! Handle popup dialog của ECUS5 với rule engine.
//! Mỗi lần click Ghi hoặc F2, có thể xuất hiện 1 trong các popup:
//!   - "Thông báo" + OK  (sau khi lưu thành công)
//!   - "Thông báo" + Yes/No (cảnh báo, confirm)
//!   - "Thông báo" + OK  (validation error)
//!
//! Chiến lược: scan 2 scope song song:
//!   - Scope 1: desktop top-level windows (cho popup truly top-level)
//!   - Scope 2: CHILDREN của ECUS5 main window (cho VB6 modal owned popup
//!              như " Thông báo" — case thực tế của ECUS5 2018)

#![cfg(windows)]

use anyhow::{anyhow, Result};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use uiautomation::controls::ControlType;
use uiautomation::types::{TreeScope, UIProperty};
use uiautomation::{UIAutomation, UIElement};

use crate::models::{ui_log, ui_log_info, LogLevel};

/// Patch 37.40: Global stop flag để dialog.rs có thể check user cancel giữa các
/// polling loop dài (handle_all_popups chờ tới 30s cho popup sau click Ghi).
/// EcusDriver::new set flag này 1 lần (OnceLock); mọi process_import/export gọi
/// chung Arc<AtomicBool> nên set 1 lần là đủ.
pub static STOP_FLAG: OnceLock<Arc<AtomicBool>> = OnceLock::new();

/// Patch 37.40: Helper check stop. Trả true nếu user đã bấm Ngưng.
#[inline]
pub fn user_cancelled() -> bool {
    STOP_FLAG.get().map(|f| f.load(Ordering::SeqCst)).unwrap_or(false)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupAction {
    ClickYes,
    ClickNo,
    ClickOk,
}

pub struct PopupRule {
    pub keyword: &'static str,
    pub action: PopupAction,
    pub note: &'static str,
}

pub const DEFAULT_RULES: &[PopupRule] = &[
    PopupRule { keyword: "Đã ghi xong", action: PopupAction::ClickOk, note: "Save thành công" },
    PopupRule { keyword: "Đã thực hiện xong", action: PopupAction::ClickOk, note: "Import Excel thành công" },
    PopupRule { keyword: "có ghi thông tin chung", action: PopupAction::ClickYes, note: "Ghi thông tin chung trước, nhập hàng sau" },
    PopupRule { keyword: "có muốn sửa lại tổng trị giá hóa đơn", action: PopupAction::ClickNo, note: "KHÔNG cộng thêm phí (giá đã bao cước)" },
    PopupRule { keyword: "sửa lại tổng trị giá", action: PopupAction::ClickNo, note: "KHÔNG sửa tổng trị giá (giá đã bao cước)" },
    PopupRule { keyword: "Chỉ nhập mã phân loại hàng hóa", action: PopupAction::ClickYes, note: "Confirm nhập mã phân loại F cho hàng đặc biệt" },
    PopupRule { keyword: "có chắc chắn muốn nhập dữ liệu", action: PopupAction::ClickYes, note: "Confirm nhập mã phân loại" },
    PopupRule { keyword: "không thể ghi dữ liệu", action: PopupAction::ClickOk, note: "Validation error — raise Err" },
    PopupRule { keyword: "bắt buộc nhập", action: PopupAction::ClickOk, note: "Validation error" },
    // Patch 37.51: Popup "Dữ liệu đã thay đổi, bạn có muốn ghi dữ liệu không?" chặn F6 trước khi Import dialog mở.
    // ClickYes để save data rồi F6 mới đi tiếp mở Import dialog (ảnh 2 user gửi 22/12 — flow 264).
    PopupRule { keyword: "Dữ liệu đã thay đổi", action: PopupAction::ClickYes, note: "Save trước khi mở dialog khác (F6 hoặc chuyển tab)" },
    PopupRule { keyword: "muốn ghi dữ liệu không", action: PopupAction::ClickYes, note: "Save trước khi chuyển context (fallback match)" },
    // Patch 37.52: Popup validation của Import dialog khi chưa set header row (user bug 22/12).
    // ClickOk để đóng popup; pipeline sẽ raise error tiếp theo (is_validation_error logic).
    PopupRule { keyword: "chưa nhập hàng đầu chứa dữ liệu", action: PopupAction::ClickOk, note: "Validation error — header row chưa được set" },
    PopupRule { keyword: "chưa nhập hàng đầu", action: PopupAction::ClickOk, note: "Validation error — header row chưa set (fallback match)" },
    // Patch 37.63.52 (Phase #8): Popup IDA khi set Mã đồng tiền của hóa đơn — VB6 hỏi
    // có sync tất cả nguyên tệ ở dòng hàng theo mã mới không. User confirm: luôn YES
    // (muốn sync — nếu không, tool dừng/lỗi + tool manual phải can thiệp).
    PopupRule { keyword: "muốn sửa tất cả các nguyên tệ", action: PopupAction::ClickYes, note: "Sync nguyên tệ dòng hàng theo mã hóa đơn (IDA)" },
    PopupRule { keyword: "nguyên tệ trên dòng hàng", action: PopupAction::ClickYes, note: "Sync nguyên tệ (fallback match)" },
];

#[derive(Debug, Clone)]
pub struct HandledDialog {
    pub text: String,
    pub matched_rule: Option<String>,
    pub action_taken: PopupAction,
    pub is_validation_error: bool,
}

pub fn wait_for_popup(uia: &UIAutomation, timeout_ms: u64) -> Option<UIElement> {
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while Instant::now() < deadline {
        if let Some(p) = find_popup(uia) {
            return Some(p);
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    None
}

// ═══════════════════════════════════════════════════════════════════════════
// FIND POPUP — scan 2 scope song song
// ═══════════════════════════════════════════════════════════════════════════

fn find_popup(uia: &UIAutomation) -> Option<UIElement> {
    // Patch 37.28: Tìm popup bằng Win32 EnumWindows (nhanh ~ms) thay vì quét UIA
    // Descendants của ECUS (hàng trăm control → 8–13s). MessageBox của VB6 luôn là
    // top-level window trong Win32 (dù UIA tree lồng nó dưới dialog), nên EnumWindows
    // bắt được cả popup "lồng trong dialog import". Có HWND rồi thì element_from_handle
    // ra UIElement để handle_popup xử lý như cũ.
    if let Some(hwnd) = find_popup_hwnd_win32() {
        let handle = uiautomation::types::Handle::from(hwnd);
        if let Ok(el) = uia.element_from_handle(handle) {
            dbg("find_popup: FOUND qua Win32 EnumWindows");
            return Some(el);
        }
        dbg("find_popup: Win32 thấy HWND nhưng element_from_handle fail → thử UIA scope1");
    }
    // Fallback: UIA scope 1 (root Children — nhanh). KHÔNG dùng scope 2 (Descendants chậm).
    if let Some(p) = find_popup_in_root(uia) {
        dbg("find_popup: FOUND trong scope 1 (desktop top-level)");
        return Some(p);
    }
    None
}

/// Patch 37.28: Quét Win32 top-level windows tìm popup theo title (~ms).
/// Trả HWND (isize) của popup đầu tiên khớp is_popup_title. Nếu không có ở top-level,
/// thử EnumChildWindows của cửa sổ ECUS (phòng popup là child window thật).
fn find_popup_hwnd_win32() -> Option<isize> {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, EnumChildWindows, GetWindowTextW, IsWindowVisible,
    };

    static FOUND: AtomicIsize = AtomicIsize::new(0);
    static ECUS: AtomicIsize = AtomicIsize::new(0);
    FOUND.store(0, Ordering::SeqCst);
    ECUS.store(0, Ordering::SeqCst);

    unsafe extern "system" fn cb_top(hwnd: HWND, _: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() { return TRUE; }
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            if is_popup_title(&title) {
                FOUND.store(hwnd.0, Ordering::SeqCst);
                return BOOL(0); // dừng enum
            }
            if ECUS.load(Ordering::SeqCst) == 0 && title.contains("ECUS") {
                ECUS.store(hwnd.0, Ordering::SeqCst);
            }
        }
        TRUE
    }

    unsafe extern "system" fn cb_child(hwnd: HWND, _: LPARAM) -> BOOL {
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len > 0 {
            let title = String::from_utf16_lossy(&buf[..len as usize]);
            if is_popup_title(&title) {
                FOUND.store(hwnd.0, Ordering::SeqCst);
                return BOOL(0);
            }
        }
        TRUE
    }

    unsafe {
        let _ = EnumWindows(Some(cb_top), LPARAM(0));
        let found = FOUND.load(Ordering::SeqCst);
        if found != 0 { return Some(found); }

        let ecus = ECUS.load(Ordering::SeqCst);
        if ecus != 0 {
            let _ = EnumChildWindows(HWND(ecus), Some(cb_child), LPARAM(0));
            let f2 = FOUND.load(Ordering::SeqCst);
            if f2 != 0 { return Some(f2); }
        }
    }
    None
}

fn find_popup_in_root(uia: &UIAutomation) -> Option<UIElement> {
    let root = uia.get_root_element().ok()?;
    let cond = window_condition(uia)?;
    let all = root.find_all(TreeScope::Children, &cond).ok()?;
    for w in all {
        if let Ok(name) = w.get_name() {
            if is_popup_title(&name) {
                return Some(w);
            }
        }
    }
    None
}

fn find_popup_under_ecus(uia: &UIAutomation) -> Option<UIElement> {
    let ecus = find_ecus_main_window(uia)?;
    let cond = window_condition(uia)?;
    // Patch 37.14: Dùng Descendants thay vì Children.
    // Popup "Thông báo" sau import Excel nằm bên trong dialog "Nhập danh mục hàng từ tập tin Excel"
    // = grandchild của ECUS5, Children chỉ thấy immediate children → miss.
    let all = ecus.find_all(TreeScope::Descendants, &cond).ok()?;
    for w in all {
        if let Ok(name) = w.get_name() {
            if is_popup_title(&name) {
                return Some(w);
            }
        }
    }
    None
}

fn find_ecus_main_window(uia: &UIAutomation) -> Option<UIElement> {
    let root = uia.get_root_element().ok()?;
    let cond = window_condition(uia)?;
    let all = root.find_all(TreeScope::Children, &cond).ok()?;
    for w in all {
        if let Ok(name) = w.get_name() {
            if name.contains("ECUS5") || name.contains("ECUS") {
                return Some(w);
            }
        }
    }
    None
}

fn window_condition(uia: &UIAutomation) -> Option<uiautomation::core::UICondition> {
    uia.create_property_condition(
        UIProperty::ControlType,
        uiautomation::variants::Variant::from(ControlType::Window as i32),
        None,
    ).ok()
}

fn is_popup_title(name: &str) -> bool {
    let n = name.trim();
    n.contains("Thông báo")
        || n.contains("Warning")
        || n.contains("Cảnh báo")
        || n.contains("Confirm")
}

fn log_window_tree_for_debug(uia: &UIAutomation) {
    let root = match uia.get_root_element() {
        Ok(r) => r,
        Err(_) => return,
    };
    let cond = match window_condition(uia) {
        Some(c) => c,
        None => return,
    };

    if let Ok(top) = root.find_all(TreeScope::Children, &cond) {
        ui_log_info(format!("🔍 [debug] Top-level desktop windows ({}):", top.len()));
        for w in &top {
            let name = w.get_name().unwrap_or_default();
            let ct = w.get_localized_control_type().unwrap_or_default();
            if !name.is_empty() {
                ui_log_info(format!("   • '{}' [{}]", name, ct));
            }
        }
    }

    if let Some(ecus) = find_ecus_main_window(uia) {
        if let Ok(kids) = ecus.find_all(TreeScope::Children, &cond) {
            ui_log_info(format!("🔍 [debug] Children của ECUS5 main window ({}):", kids.len()));
            for w in &kids {
                let name = w.get_name().unwrap_or_default();
                let ct = w.get_localized_control_type().unwrap_or_default();
                ui_log_info(format!("   • '{}' [{}]", name, ct));
            }
        }
    } else {
        ui_log(LogLevel::Warn, "🔍 [debug] KHÔNG tìm thấy ECUS5 main window ở top-level!".to_string());
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// HWND + Win32 helpers
// ═══════════════════════════════════════════════════════════════════════════

fn popup_hwnd(el: &UIElement) -> Option<isize> {
    el.get_native_window_handle().ok().and_then(|h| {
        let v: isize = h.into();
        if v == 0 { None } else { Some(v) }
    })
}

fn click_button_via_win32(popup_hwnd: isize, button_names: &[&str]) -> bool {
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE, FALSE, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumChildWindows, GetWindowTextW, GetWindowTextLengthW,
        SendMessageW, BM_CLICK,
    };

    static TARGET_NAMES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
    static FOUND_BTN: AtomicIsize = AtomicIsize::new(0);
    {
        let mut v = TARGET_NAMES.lock().unwrap();
        v.clear();
        v.extend(button_names.iter().map(|s| s.trim_start_matches('&').to_lowercase()));
    }
    FOUND_BTN.store(0, Ordering::SeqCst);

    unsafe extern "system" fn callback(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        let len = unsafe { GetWindowTextLengthW(hwnd) };
        if len <= 0 { return TRUE; }
        let mut buf = vec![0u16; (len + 1) as usize];
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        if n <= 0 { return TRUE; }
        let title = String::from_utf16_lossy(&buf[..n as usize]);
        let clean = title.trim().trim_start_matches('&').to_lowercase();
        let names = TARGET_NAMES.lock().unwrap();
        for name in names.iter() {
            if clean == *name {
                FOUND_BTN.store(hwnd.0 as isize, Ordering::SeqCst);
                return FALSE;
            }
        }
        TRUE
    }

    unsafe {
        let _ = EnumChildWindows(HWND(popup_hwnd), Some(callback), LPARAM(0));
    }

    let btn_h = FOUND_BTN.load(Ordering::SeqCst);
    if btn_h == 0 { return false; }

    unsafe {
        let _ = SendMessageW(HWND(btn_h), BM_CLICK, WPARAM(0), LPARAM(0));
    }
    true
}

pub fn read_popup_text(uia: &UIAutomation, popup: &UIElement) -> String {
    let cond = match uia.create_property_condition(
        UIProperty::ControlType,
        uiautomation::variants::Variant::from(ControlType::Text as i32),
        None,
    ) {
        Ok(c) => c,
        Err(_) => return String::new(),
    };
    let list = popup
        .find_all(TreeScope::Descendants, &cond)
        .unwrap_or_default();
    let mut s = String::new();
    for el in list {
        if let Ok(name) = el.get_name() {
            if !name.is_empty() {
                s.push_str(&name);
                s.push(' ');
            }
        }
    }
    s.trim().to_string()
}

pub fn match_rule(text: &str) -> Option<&'static PopupRule> {
    let lower = text.to_lowercase();
    DEFAULT_RULES
        .iter()
        .find(|r| lower.contains(&r.keyword.to_lowercase()))
}

pub fn handle_popup(
    uia: &UIAutomation,
    popup: &UIElement,
) -> Result<HandledDialog> {
    let text = read_popup_text(uia, popup);
    dbg(&format!("=== handle_popup ==="));
    dbg(&format!("popup text: '{}'", text));
    let pname = popup.get_name().unwrap_or_default();
    let hwnd_opt = popup_hwnd(popup);
    if !pname.is_empty() {
        dbg(&format!("popup window name: '{}'", pname));
    }
    if let Some(h) = hwnd_opt {
        dbg(&format!("popup HWND: {:#x}", h));
    } else {
        dbg("popup HWND: <none>");
    }

    ui_log_info(format!(
        "📣 Popup phát hiện: title='{}' hwnd={} text='{}'",
        pname,
        hwnd_opt.map(|h| format!("{:#x}", h)).unwrap_or_else(|| "<none>".into()),
        truncate(&text, 140)
    ));

    let rule = match_rule(&text);
    let (action, note) = match rule {
        Some(r) => (r.action, r.note.to_string()),
        None => {
            dbg(&format!("No matching rule for text: '{}'", text));
            ui_log(LogLevel::Error, format!(
                "❌ Popup không khớp rule nào: '{}'", truncate(&text, 160)
            ));
            return Err(anyhow!(
                "Popup không xác định: \"{}\" — cần user can thiệp thủ công",
                text
            ));
        }
    };
    dbg(&format!("matched rule: {:?} → {}", action, note));
    ui_log_info(format!("🎯 Khớp rule: {:?} ({})", action, note));

    let candidate_names: &[&str] = match action {
        PopupAction::ClickYes => &["Yes", "&Yes", "Có", "&Có", "Y"],
        PopupAction::ClickNo  => &["No",  "&No",  "Không", "&Không", "N"],
        PopupAction::ClickOk  => &["OK",  "&OK",  "Ok",  "Đồng ý", "&Đồng ý"],
    };

    let mut succeeded = false;
    if let Some(h) = popup_hwnd(popup) {
        ui_log_info(format!(
            "🔹 [1/5] Win32 BM_CLICK → tìm button {:?} trong hwnd {:#x}",
            candidate_names, h
        ));
        let found = click_button_via_win32(h, candidate_names);
        if found {
            ui_log_info("   ↳ Đã tìm thấy button và gửi BM_CLICK, chờ 400ms…".to_string());
            std::thread::sleep(Duration::from_millis(400));
            if wait_for_popup(uia, 150).is_none() {
                ui_log_info("   ✅ Strategy 1/5 THÀNH CÔNG — popup đã đóng".to_string());
                succeeded = true;
            } else {
                ui_log(LogLevel::Warn, "   ⚠️ Gửi BM_CLICK xong nhưng popup CHƯA đóng".to_string());
            }
        } else {
            ui_log(LogLevel::Warn, "   ⚠️ Không tìm thấy button qua Win32 EnumChildWindows".to_string());
        }
    } else {
        ui_log(LogLevel::Warn, "🔹 [1/5] Win32 BM_CLICK: BỎ QUA (không lấy được HWND)".to_string());
    }

    let btn_el = if succeeded { None } else {
        candidate_names.iter().find_map(|n| find_button_in(uia, popup, n))
    };

    if !succeeded {
        ui_log_info(format!(
            "🔹 [2/5] UIA InvokePattern → btn_el {}",
            if btn_el.is_some() { "TÌM THẤY" } else { "KHÔNG tìm thấy qua UIA" }
        ));
        if let Some(ref btn) = btn_el {
            let _ = btn.set_focus();
            std::thread::sleep(Duration::from_millis(80));
            match btn.get_pattern::<uiautomation::patterns::UIInvokePattern>() {
                Ok(p) => match p.invoke() {
                    Ok(_) => {
                        ui_log_info("   ↳ invoke() OK, chờ 300ms…".to_string());
                        std::thread::sleep(Duration::from_millis(300));
                        if wait_for_popup(uia, 100).is_none() {
                            ui_log_info("   ✅ Strategy 2/5 THÀNH CÔNG".to_string());
                            succeeded = true;
                        } else {
                            ui_log(LogLevel::Warn, "   ⚠️ invoke() OK nhưng popup CHƯA đóng".to_string());
                        }
                    }
                    Err(e) => ui_log(LogLevel::Warn, format!("   ⚠️ invoke() FAIL: {}", e)),
                },
                Err(e) => ui_log(LogLevel::Warn, format!("   ⚠️ Button ko hỗ trợ InvokePattern: {}", e)),
            }
        }
    }

    if !succeeded {
        ui_log_info(format!(
            "🔹 [3/5] Mouse click giữa button — btn_el {}",
            if btn_el.is_some() { "có" } else { "KHÔNG có (bỏ qua)" }
        ));
        if let Some(ref btn) = btn_el {
            if let Ok(rect) = btn.get_bounding_rectangle() {
                let cx = (rect.get_left() + rect.get_right()) / 2;
                let cy = (rect.get_top() + rect.get_bottom()) / 2;
                ui_log_info(format!(
                    "   ↳ Click tại ({},{}) rect L={} T={} R={} B={}",
                    cx, cy, rect.get_left(), rect.get_top(),
                    rect.get_right(), rect.get_bottom()
                ));
                mouse_click_abs(cx, cy);
                std::thread::sleep(Duration::from_millis(400));
                if wait_for_popup(uia, 100).is_none() {
                    ui_log_info("   ✅ Strategy 3/5 THÀNH CÔNG".to_string());
                    succeeded = true;
                } else {
                    ui_log(LogLevel::Warn, "   ⚠️ Đã click chuột nhưng popup CHƯA đóng".to_string());
                }
            } else {
                ui_log(LogLevel::Warn, "   ⚠️ Không lấy được bounding_rectangle của button".to_string());
            }
        }
    }

    if !succeeded {
        ui_log_info(format!("🔹 [4/5] Keyboard Alt+<accel> cho {:?}", action));
        let _ = popup.set_focus();
        std::thread::sleep(Duration::from_millis(150));
        send_popup_keyboard(action);
        std::thread::sleep(Duration::from_millis(400));
        if wait_for_popup(uia, 100).is_none() {
            ui_log_info("   ✅ Strategy 4/5 THÀNH CÔNG".to_string());
            succeeded = true;
        } else {
            ui_log(LogLevel::Warn, "   ⚠️ Đã gửi Alt+<accel> nhưng popup CHƯA đóng".to_string());
        }
    }

    if !succeeded {
        ui_log_info("🔹 [5/5] Focus popup + Enter (default button)".to_string());
        let _ = popup.set_focus();
        std::thread::sleep(Duration::from_millis(100));
        send_popup_keyboard(PopupAction::ClickOk);
        std::thread::sleep(Duration::from_millis(400));
        if wait_for_popup(uia, 100).is_none() {
            ui_log_info("   ✅ Strategy 5/5 THÀNH CÔNG (Enter)".to_string());
            succeeded = true;
        } else {
            ui_log(LogLevel::Error, "   ❌ Enter cũng FAIL — TẤT CẢ 5 STRATEGY ĐỀU KHÔNG ĐÓNG ĐƯỢC POPUP".to_string());
        }
    }

    if succeeded {
        ui_log_info(format!("✅ handle_popup DONE: {:?} ({})", action, note));
    } else {
        ui_log(LogLevel::Error, format!(
            "❌ handle_popup FAIL: popup không đóng được. Rule={:?} text='{}'",
            action, truncate(&text, 120)
        ));
    }

    let is_err = text.to_lowercase().contains("không thể ghi")
        || text.to_lowercase().contains("bắt buộc");

    Ok(HandledDialog {
        text,
        matched_rule: Some(note),
        action_taken: action,
        is_validation_error: is_err,
    })
}

fn mouse_click_abs(x: i32, y: i32) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEINPUT,
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    };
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
                dx: nx, dy: ny,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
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

fn send_popup_keyboard(action: PopupAction) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
        KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VIRTUAL_KEY,
    };
    const VK_MENU: u16 = 0x12;
    const VK_Y: u16 = 0x59;
    const VK_N: u16 = 0x4E;
    const VK_RETURN: u16 = 0x0D;

    unsafe fn press_combo(with_alt: bool, vk: u16) {
        let mut inputs: Vec<INPUT> = Vec::new();
        let mk = |vk: u16, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk), wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0, dwExtraInfo: 0,
            }},
        };
        if with_alt { inputs.push(mk(VK_MENU, false)); }
        inputs.push(mk(vk, false));
        inputs.push(mk(vk, true));
        if with_alt { inputs.push(mk(VK_MENU, true)); }
        unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32); }
    }

    unsafe {
        match action {
            PopupAction::ClickYes => press_combo(true, VK_Y),
            PopupAction::ClickNo  => press_combo(true, VK_N),
            PopupAction::ClickOk  => press_combo(false, VK_RETURN),
        }
    }
}

fn find_button_in(uia: &UIAutomation, popup: &UIElement, name: &str) -> Option<UIElement> {
    if let Ok(cond_type) = uia.create_property_condition(
        UIProperty::ControlType,
        uiautomation::variants::Variant::from(ControlType::Button as i32),
        None,
    ) {
        if let Ok(buttons) = popup.find_all(TreeScope::Descendants, &cond_type) {
            let target = name.trim_start_matches('&').trim();
            for b in &buttons {
                if let Ok(n) = b.get_name() {
                    let btn_name = n.trim().trim_start_matches('&');
                    if btn_name.eq_ignore_ascii_case(target)
                        || btn_name.eq_ignore_ascii_case(name.trim())
                    {
                        dbg(&format!("find_button_in: tìm thấy '{}' (ControlType=Button)", n));
                        return Some(b.clone());
                    }
                }
            }
        }
    }

    if let Ok(cond_name) = uia.create_property_condition(
        UIProperty::Name,
        uiautomation::variants::Variant::from(name.trim_start_matches('&')),
        None,
    ) {
        if let Ok(el) = popup.find_first(TreeScope::Descendants, &cond_name) {
            dbg(&format!("find_button_in: tìm thấy '{}' qua Name match (bất kỳ type)", name));
            return Some(el);
        }
    }

    dbg(&format!("find_button_in: KHÔNG tìm thấy button '{}'", name));
    None
}

pub fn dbg(msg: &str) {
    let path = debug_log_path();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true).append(true).open(&path)
    {
        use std::io::Write;
        let ts = chrono::Local::now().format("%H:%M:%S%.3f");
        let _ = writeln!(f, "[{ts}] [dialog] {msg}");
    }
}

fn debug_log_path() -> std::path::PathBuf {
    if let Some(home) = dirs::home_dir() {
        home.join("ddc_debug.log")
    } else {
        std::env::temp_dir().join("ddc_debug.log")
    }
}

fn truncate(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(max + 3);
    for (i, ch) in s.chars().enumerate() {
        if i >= max { out.push('…'); break; }
        if ch == '\n' || ch == '\r' { out.push(' '); } else { out.push(ch); }
    }
    out
}

pub fn handle_all_popups(
    uia: &UIAutomation,
    total_timeout_ms: u64,
) -> Result<Vec<HandledDialog>> {
    let start = Instant::now();
    ui_log_info(format!(
        "🔎 handle_all_popups: bắt đầu scan (budget={}ms)", total_timeout_ms
    ));
    let deadline = start + Duration::from_millis(total_timeout_ms);
    let mut handled = Vec::new();
    let mut iteration = 0u32;

    loop {
        // Patch 37.40: check user cancel mỗi iteration — tránh chờ full 30s khi user bấm Ngưng
        if user_cancelled() {
            ui_log(LogLevel::Warn,
                "🛑 handle_all_popups: dừng do user cancel".to_string());
            return Err(anyhow!("Pipeline cancelled by user"));
        }
        iteration += 1;
        let remaining = deadline
            .saturating_duration_since(Instant::now())
            .as_millis() as u64;
        if remaining < 100 {
            let elapsed = start.elapsed().as_millis();
            ui_log_info(format!(
                "🔎 handle_all_popups: HẾT GIỜ sau {}ms ({} lần scan), đã xử lý={}",
                elapsed, iteration - 1, handled.len()
            ));
            if handled.is_empty() {
                log_window_tree_for_debug(uia);
            }
            break;
        }
        // Patch 37.40: Shorter wait slice (1000ms thay vì 2000ms) để stop check kịp
        match wait_for_popup(uia, remaining.min(1000)) {
            Some(popup) => {
                ui_log_info(format!(
                    "🔎 handle_all_popups: scan lần #{} — phát hiện popup", iteration
                ));
                let h = handle_popup(uia, &popup)?;
                let is_err = h.is_validation_error;
                handled.push(h);
                if is_err {
                    ui_log(LogLevel::Error,
                        "🛑 handle_all_popups: dừng vì validation error".to_string());
                    return Err(anyhow!(
                        "Validation error từ ECUS — dừng pipeline, cần user kiểm tra form"
                    ));
                }
            }
            None => {
                if !handled.is_empty() {
                    let elapsed = start.elapsed().as_millis();
                    ui_log_info(format!(
                        "🔎 handle_all_popups: không còn popup sau {}ms, đã xử lý={}",
                        elapsed, handled.len()
                    ));
                    break;
                }
            }
        }
    }
    Ok(handled)
}