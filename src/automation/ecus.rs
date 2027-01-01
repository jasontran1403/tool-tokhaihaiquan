//! EcusDriver â€” Ä‘iá»u khiá»ƒn ECUS5-VNACCS 2018 qua UI Automation.
//! Windows-only.
//!
//! Patch 34 changes:
//!   - Revert set_field vá» ValuePattern-only (Patch 27 style) â€” proven work
//!   - set_field_in_section cÅ©ng ValuePattern-only
//!   - THÃŠM set_field_masked() â€” keyboard typing cho VB6 masked numeric
//!     DÃ¹ng cho: Sá»‘ lÆ°á»£ng kiá»‡n, Tá»•ng trá»ng lÆ°á»£ng
//!   - Giá»¯ fix F6 click grid
//!   - Giá»¯ scroll xuá»‘ng bottom cho Váº­n chuyá»ƒn section
//!   - Bá» structural lookup (Ä‘Ã´i khi tráº£ wrong element)

#![cfg(windows)]

use super::dialog::{self, HandledDialog};
use super::flight_rules;
use super::locator::{Locator, get_rect};
// Patch 37.63.40: timing instrumentation â€” ghi log ms chi tiáº¿t vÃ o file .txt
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

/// Patch 37.44: Version ECUS5 â€” khÃ¡c version â†’ khÃ¡c label dialog Excel.
#[derive(Debug, Clone)]
enum EcusVersion {
    /// 6.0.264 (mÃ¡y cÅ©/server): "Nháº­p danh má»¥c hÃ ng tá»« táº­p tin", nÃºt "Ghi"
    V264,
    /// 6.0.268 (mÃ¡y má»›i): "Nháº­p danh sÃ¡ch hÃ ng tá»« file Excel", nÃºt "Thá»±c hiá»‡n"
    V268,
    /// KhÃ¡c (má»›i hÆ¡n) â€” throw lá»—i Ä‘á»ƒ app.rs show popup liÃªn há»‡ IT
    Unknown(String),
}

/// Parse "Version: X.Y.Z" tá»« title ECUS5.
/// VÃ­ dá»¥: "ECUS5-VNACCS 2018 ... Version: 6.0.268 Lastupdate: ..." â†’ Some("6.0.268")
fn parse_version_from_title(title: &str) -> Option<String> {
    let marker = "Version:";
    let idx = title.find(marker)?;
    let rest = &title[idx + marker.len()..];
    let rest = rest.trim_start();
    // Láº¥y token tá»›i whitespace Ä‘áº§u tiÃªn
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let ver = rest[..end].trim();
    if ver.is_empty() { None } else { Some(ver.to_string()) }
}

pub struct EcusResult {
    pub popups_handled: Vec<HandledDialog>,
    pub saved_ok: bool,
    /// Patch 37.62: STT tá» khai (Ä‘á»c tá»« edit cáº¡nh label "STT:" sau Click Ghi thÃ nh cÃ´ng).
    pub so_to_khai: Option<String>,
    /// Phase #11: ÄÆ°á»ng dáº«n file tá» khai (ToKhaiHQ7N_/X_.xls(x)) Ä‘Ã£ "In TK" + Cáº®T
    /// vá» folder cá»§a invoice. None náº¿u In TK fail hoáº·c khÃ´ng tÃ¬m tháº¥y file export.
    /// Worker sáº½ dÃ¹ng path nÃ y Ä‘á»ƒ Ä‘áº©y ngÆ°á»£c file lÃªn server sau khi xong job.
    pub tokhai_file: Option<String>,
}

pub struct EcusDriver {
    uia: UIAutomation,
    /// Shared stop flag â€” UI thread set true khi user báº¥m NgÆ°ng.
    /// Kiá»ƒm tra giá»¯a má»—i nhÃ³m field Ä‘á»ƒ dá»«ng sá»›m.
    stopped: Arc<AtomicBool>,
}

impl EcusDriver {
    pub fn new(stopped: Arc<AtomicBool>) -> Result<Self> {
        let uia = UIAutomation::new()
            .map_err(|e| anyhow!("Khá»Ÿi táº¡o UIAutomation fail: {}", e))?;
        // Patch 37.40: Expose stopped flag cho dialog.rs handle_all_popups chá» popup cÃ³ interrupt check
        let _ = dialog::STOP_FLAG.set(stopped.clone());
        Ok(Self { uia, stopped })
    }

    /// Kiá»ƒm tra stop flag. Tráº£ Err náº¿u user Ä‘Ã£ báº¥m dá»«ng.
    fn check_stopped(&self) -> Result<()> {
        if self.stopped.load(Ordering::SeqCst) {
            use crate::models::{ui_log, LogLevel};
            ui_log(LogLevel::Warn, "â¸ User Ä‘Ã£ báº¥m dá»«ng â€” abort pipeline".to_string());
            Err(anyhow!("Pipeline bá»‹ dá»«ng bá»Ÿi user"))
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
        // Patch 37.25: Náº¿u form EDA ÄÃƒ Má»ž Sáº´N â†’ dÃ¹ng láº¡i.
        if let Ok(existing) = Locator::attach("Tá» khai xuáº¥t kháº©u - Export declaration") {
            ui_log_info("[open_eda] Form EDA Ä‘Ã£ má»Ÿ sáºµn â†’ dÃ¹ng láº¡i (bá» qua má»Ÿ má»›i)");
            let _ = ensure_window_maximized(&existing);
            // Patch 37.63.45: pre-warm snapshot â€” trÃ¡nh 4s lag á»Ÿ field Ä‘áº§u
            self.prewarm_form_snapshot(&existing, "EDA");
            return Ok(existing);
        }

        // Patch 37.43: Náº¿u form NHáº¬P kháº©u (IDA) Ä‘ang má»Ÿ nháº§m â†’ ÄÃ“NG trÆ°á»›c khi má»Ÿ EDA.
        if let Ok(wrong) = Locator::attach("Tá» khai nháº­p kháº©u - Import declaration") {
            ui_log(LogLevel::Warn,
                "[open_eda] âš  Form IDA Ä‘ang má»Ÿ nháº§m â†’ Ä‘Ã³ng trÆ°á»›c khi má»Ÿ EDA");
            let _ = self.close_form_window(&wrong, "IDA");
            thread::sleep(Duration::from_millis(300)); // Patch 37.63.45: 500â†’300ms
        }

        // ChÆ°a cÃ³ form â†’ má»Ÿ má»›i qua menu.
        ui_log_info("[open_eda] Má»Ÿ form EDA qua menu");
        let main = Locator::attach_main_only()?;
        main.focus_main()?;
        thread::sleep(Duration::from_millis(80)); // Patch 37.63.45: 150â†’80ms
        send_key(VK_ESCAPE)?;
        thread::sleep(Duration::from_millis(50)); // Patch 37.63.45: 100â†’50ms
        send_alt_combo(VK_T)?;
        // Patch 37.63.45: 400â†’200ms. Menu dropdown xuáº¥t hiá»‡n < 150ms; náº¿u invoke_name
        // fail thÃ¬ retry path bÃªn dÆ°á»›i sáº½ handle. Tiáº¿t kiá»‡m 200ms Ã— 5 invoice = 1s/JOB.
        thread::sleep(Duration::from_millis(200));
        // Patch 37.47: Retry menu item náº¿u Alt+T miss (focus bá»‹ máº¥t do invoice trÆ°á»›c)
        let menu_item = "ÄÄƒng kÃ½ má»›i tá» khai xuáº¥t kháº©u (EDA)";
        if let Err(e1) = main.invoke_name(menu_item) {
            ui_log(LogLevel::Warn, format!(
                "[open_eda] Menu láº§n 1 fail ({}), retry Alt+T", e1));
            let _ = send_key(VK_ESCAPE);
            thread::sleep(Duration::from_millis(200)); // 300â†’200ms
            let _ = dialog::handle_all_popups(&self.uia, 2_000);
            main.focus_main()?;
            thread::sleep(Duration::from_millis(150)); // 250â†’150ms
            send_alt_combo(VK_T)?;
            thread::sleep(Duration::from_millis(400)); // 700â†’400ms
            main.invoke_name(menu_item)?;
        }

        let t_open = std::time::Instant::now();
        let form = attach_form_with_retry("Tá» khai xuáº¥t kháº©u - Export declaration")?;
        let open_ms = t_open.elapsed().as_millis();
        let t_max = std::time::Instant::now();
        ensure_window_maximized(&form)?;
        let max_ms = t_max.elapsed().as_millis();
        // Patch 37.63.45: Pre-warm snapshot ngay sau maximize. LÃ½ do: láº§n find_edit_after_label
        // Äáº¦U TIÃŠN trÃªn form má»›i máº¥t ~3-4s Ä‘á»ƒ UIA walk toÃ n descendants (snapshot build).
        // Dá»i chi phÃ­ 3-4s nÃ y sang open_eda Ä‘á»ƒ khÃ´ng Äƒn vÃ o field "MÃ£ loáº¡i hÃ¬nh" Ä‘áº§u.
        // Field Ä‘áº§u sau khi pre-warm chá»‰ cÃ²n ~50ms thay vÃ¬ 3-4s.
        let t_warm = std::time::Instant::now();
        self.prewarm_form_snapshot(&form, "EDA");
        ui_log_info(format!("[open_eda] Má»Ÿ form xong | chá» form {}ms, maximize {}ms, pre-warm snapshot {}ms",
            open_ms, max_ms, t_warm.elapsed().as_millis()));
        Ok(form)
    }

    /// Patch 37.63.45: Pre-warm snapshot â€” cháº¡y 1 láº§n find_edit_after_label dummy Ä‘á»ƒ
    /// trigger UIA quÃ©t toÃ n bá»™ descendants + build snapshot (patch 37.26). Sau Ä‘Ã³ cÃ¡c
    /// set_field tiáº¿p theo khá»›p qua snapshot in-memory, khÃ´ng gá»i UIA ná»¯a â†’ FIND ~0ms.
    /// An toÃ n khi label khÃ´ng tá»“n táº¡i (dummy): ignore error, snapshot váº«n Ä‘Æ°á»£c build
    /// qua ensure_snapshot() trong find_edit_after_label.
    fn prewarm_form_snapshot(&self, form: &Locator, flow_tag: &str) {
        use crate::models::ui_log_info;
        // Dummy find: label "MÃ£ loáº¡i hÃ¬nh:" tá»“n táº¡i á»Ÿ cáº£ EDA + IDA tab 1
        let _ = form.find_edit_after_label("MÃ£ loáº¡i hÃ¬nh:", 0);
        // Patch 37.63.47: Pre-warm scrollbar lookup luÃ´n trong lÃºc open form.
        // find_all(ScrollBar descendants) máº¥t ~3-4s â€” dá»i sang Ä‘Ã¢y Ä‘á»ƒ scroll_form_to_top
        // invoice Ä‘áº§u khÃ´ng bá»‹ 4s lag. HoÃ n toÃ n trong suá»‘t vá»›i user vÃ¬ open_eda vá»‘n
        // Ä‘Ã£ chá» form render (~25s), 3s pre-warm scroll lÃ  noise.
        self.prewarm_scroll_cache(form, flow_tag);
        ui_log_info(format!("[prewarm/{}] Snapshot + scroll cache Ä‘Ã£ sáºµn sÃ ng", flow_tag));
    }

    /// Patch 37.63.47/48: Pre-warm scrollbar + thumb cache (thread-local HWND-keyed)
    /// Ä‘á»ƒ láº§n scroll Ä‘áº§u tiÃªn cá»§a invoice khÃ´ng bá»‹ 4s UIA find_all Descendants.
    /// Phase #4: Skip náº¿u HWND Ä‘Ã£ cached á»Ÿ thread-local â€” invoice sau Ä‘áº¿n Ä‘Ã¢y
    /// prewarm tráº£ vá» ngay (0ms).
    fn prewarm_scroll_cache(&self, form: &Locator, flow_tag: &str) {
        use crate::models::ui_log_info;
        use uiautomation::controls::ControlType;
        use uiautomation::types::{TreeScope, UIProperty};
        use uiautomation::variants::Variant;
        use crate::automation::locator::{get_cached_scroll, set_cached_scroll};

        let hwnd = form.native_hwnd().unwrap_or(0);
        // Náº¿u Ä‘Ã£ cache á»Ÿ thread-local â†’ skip (invoice sau trong cÃ¹ng JOB)
        if hwnd != 0 && get_cached_scroll(hwnd).is_some() {
            ui_log_info(format!(
                "[prewarm_scroll/{}] L2 cache Ä‘Ã£ HIT (hwnd={:#x}) â€” skip prewarm", flow_tag, hwnd));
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
                    "[prewarm_scroll/{}] Scrollbar + thumb cached vÃ o L2 (hwnd={:#x}) trong {}ms",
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
        // Patch 37.25: DÃ¹ng láº¡i form IDA náº¿u Ä‘Ã£ má»Ÿ sáºµn.
        if let Ok(existing) = Locator::attach("Tá» khai nháº­p kháº©u - Import declaration") {
            ui_log_info("[open_ida] Form IDA Ä‘Ã£ má»Ÿ sáºµn â†’ dÃ¹ng láº¡i (bá» qua má»Ÿ má»›i)");
            let _ = ensure_window_maximized(&existing);
            // Patch 37.63.45: pre-warm snapshot
            self.prewarm_form_snapshot(&existing, "IDA");
            return Ok(existing);
        }

        // Patch 37.43: Náº¿u form XUáº¤T kháº©u (EDA) Ä‘ang má»Ÿ nháº§m â†’ ÄÃ“NG trÆ°á»›c.
        if let Ok(wrong) = Locator::attach("Tá» khai xuáº¥t kháº©u - Export declaration") {
            ui_log(LogLevel::Warn,
                "[open_ida] âš  Form EDA Ä‘ang má»Ÿ nháº§m â†’ Ä‘Ã³ng trÆ°á»›c khi má»Ÿ IDA");
            let _ = self.close_form_window(&wrong, "EDA");
            thread::sleep(Duration::from_millis(300)); // Patch 37.63.45: 500â†’300ms
        }

        ui_log_info("[open_ida] Má»Ÿ form IDA qua menu");
        let main = Locator::attach_main_only()?;
        main.focus_main()?;
        thread::sleep(Duration::from_millis(80));   // Patch 37.63.45: 150â†’80ms
        send_key(VK_ESCAPE)?;
        thread::sleep(Duration::from_millis(50));   // Patch 37.63.45: 100â†’50ms
        send_alt_combo(VK_T)?;
        thread::sleep(Duration::from_millis(200));  // Patch 37.63.45: 400â†’200ms
        // Patch 37.47: Retry menu item náº¿u Alt+T miss (focus bá»‹ máº¥t do invoice trÆ°á»›c)
        let menu_item = "ÄÄƒng kÃ½ má»›i tá» khai nháº­p kháº©u (IDA)";
        if let Err(e1) = main.invoke_name(menu_item) {
            ui_log(LogLevel::Warn, format!(
                "[open_ida] Menu láº§n 1 fail ({}), retry Alt+T", e1));
            let _ = send_key(VK_ESCAPE);
            thread::sleep(Duration::from_millis(200));
            let _ = dialog::handle_all_popups(&self.uia, 2_000);
            main.focus_main()?;
            thread::sleep(Duration::from_millis(150));
            send_alt_combo(VK_T)?;
            thread::sleep(Duration::from_millis(400));
            main.invoke_name(menu_item)?;
        }

        let form = attach_form_with_retry("Tá» khai nháº­p kháº©u - Import declaration")?;
        ensure_window_maximized(&form)?;
        // Patch 37.63.45: pre-warm snapshot
        self.prewarm_form_snapshot(&form, "IDA");
        Ok(form)
    }

    /// Patch 37.43: ÄÃ³ng form window â€” click nÃºt "ÄÃ³ng" + handle popup confirm.
    /// KhÃ´ng throw náº¿u khÃ´ng Ä‘Ã³ng Ä‘Æ°á»£c (best-effort â€” menu má»Ÿ má»›i sáº½ reopen hoáº·c fail rÃµ).
    fn close_form_window(&self, form: &Locator, flow_tag: &str) -> Result<()> {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        ui_log_info(format!("[close_form] ÄÃ³ng form {}", flow_tag));
        match form.find_button_by_name("ÄÃ³ng") {
            Ok(btn) => {
                if let Ok(r) = btn.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    mouse_click_abs(cx, cy);
                } else {
                    let _ = Locator::invoke(&btn);
                }
                thread::sleep(Duration::from_millis(500));
                // Confirm popup "Báº¡n cÃ³ muá»‘n Ä‘Ã³ng?" náº¿u cÃ³ â€” rule default ClickYes
                let _ = dialog::handle_all_popups(&self.uia, 3_000);
                ui_log_info(format!("[close_form] ÄÃ£ Ä‘Ã³ng form {}", flow_tag));
                Ok(())
            }
            Err(e) => {
                ui_log(LogLevel::Warn,
                    format!("[close_form] KhÃ´ng tÃ¬m Ä‘Æ°á»£c nÃºt ÄÃ³ng cá»§a {} ({}) â€” thá»­ Alt+F4",
                        flow_tag, e));
                // Fallback: Alt+F4 Ä‘Ã³ng window hiá»‡n táº¡i
                let _ = send_alt_combo(VK_F4);
                thread::sleep(Duration::from_millis(500));
                let _ = dialog::handle_all_popups(&self.uia, 2_000);
                Ok(())
            }
        }
    }

    /// Patch 37.41: HoÃ n chá»‰nh process_import theo Ä‘Ãºng form layout IDA.
    ///
    /// Thá»© tá»± (Tab TTC â†’ Tab TTC2 â†’ Tab DSH â†’ quay láº¡i TTC â†’ Ghi):
    ///   Tab 1 "ThÃ´ng tin chung":
    ///     NhÃ³m 1: MÃ£ loáº¡i hÃ¬nh, MÃ£ phÃ¢n loáº¡i HH (F2), CÆ¡ quan HQ, PhÃ¢n loáº¡i CN/TC,
    ///             MÃ£ bá»™ pháº­n, MÃ£ hiá»‡u phÆ°Æ¡ng thá»©c VC
    ///     NhÃ³m 2: NgÆ°á»i xuáº¥t kháº©u (TÃªn, Äá»‹a chá»‰ 4 Ã´, MÃ£ nÆ°á»›c)
    ///     NhÃ³m 3: Váº­n Ä‘Æ¡n (Sá»‘ VÄ dÃ²ng 1, Sá»‘ kiá»‡n, Trá»ng lÆ°á»£ng, MÃ£ lÆ°u kho,
    ///             PhÆ°Æ¡ng tiá»‡n VC Ã´ 2, NgÃ y hÃ ng Ä‘áº¿n, Äá»‹a Ä‘iá»ƒm dá»¡/xáº¿p hÃ ng)
    ///   Tab 2 "ThÃ´ng tin chung 2":
    ///     NhÃ³m 4: HÃ³a Ä‘Æ¡n thÆ°Æ¡ng máº¡i
    ///     NhÃ³m 5: Tá» khai trá»‹ giÃ¡ (MÃ£ phÃ¢n loáº¡i=7, Chi tiáº¿t khai trá»‹ giÃ¡)
    ///     NhÃ³m 6: ThÃ´ng tin váº­n chuyá»ƒn (NgÃ y khá»Ÿi hÃ nh, Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch báº£o thuáº¿)
    ///     NhÃ³m 7: Pháº§n ghi chÃº (ThÃ´ng tin khÃ¡c)
    ///   Tab 3 "Danh sÃ¡ch hÃ ng": Import Excel qua F6 (giá»‘ng XK)
    ///   â†’ quay láº¡i Tab 1 â†’ Ghi â†’ popup chÃªnh lá»‡ch chá»n No â†’ final action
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

        // Step ordering cho IMPORT (reuse biáº¿n flag XK):
        //   VanDon  â†’ skip nhÃ³m 1 (báº¯t Ä‘áº§u tá»« Váº­n Ä‘Æ¡n trÃªn tab TTC)
        //   HoaDon  â†’ skip nhÃ³m 1+2+3 (nháº£y sang tab TTC2 HÃ³a Ä‘Æ¡n)
        //   DSH     â†’ skip háº¿t TTC+TTC2, chá»‰ cháº¡y Import Excel + Ghi
        let skip_to_van_don = matches!(start_step, EcusStartStep::VanDon);
        let skip_to_hoa_don = matches!(start_step, EcusStartStep::HoaDon);
        let skip_to_dsh     = matches!(start_step, EcusStartStep::DanhSachHang);

        // Compute ngay_khoi_hanh (fallback = ngay_hang_den + 3 náº¿u AI null)
        let _ngay_khoi_hanh: Option<String> = data.ngay_khoi_hanh.clone().or_else(|| {
            data.ngay_hang_den.as_deref().and_then(|d| flight_rules::add_days_ddmmyyyy(d, 3))
        });

        // â•â•â•â•â•â•â•â•â•â•â•â•â•â•â• TAB 1: ThÃ´ng tin chung â•â•â•â•â•â•â•â•â•â•â•â•â•â•â•
        // Form IDA má»Ÿ default á»Ÿ tab TTC â€” khÃ´ng cáº§n switch.

        // â”€â”€ NhÃ³m 1: MÃ£ loáº¡i hÃ¬nh + HQ + PhÃ¢n loáº¡i CN/TC + MÃ£ bá»™ pháº­n + PhÆ°Æ¡ng thá»©c VC â”€â”€
        if !skip_to_van_don && !skip_to_hoa_don && !skip_to_dsh {
            let ma_loai_hinh = data.ma_loai_hinh.as_deref().unwrap_or("E11");
            progress(&format!("IDA: MÃ£ loáº¡i hÃ¬nh = {}", ma_loai_hinh), 72.0);
            self.set_field(form, "MÃ£ loáº¡i hÃ¬nh:", ma_loai_hinh, 0)?;
            self.press_tab()?;

            progress("IDA: MÃ£ phÃ¢n loáº¡i hÃ ng hÃ³a = F", 73.0);
            self.set_field_with_f2(form, "MÃ£ phÃ¢n loáº¡i hÃ ng hÃ³a:", "F")?;

            self.check_stopped()?;

            progress("IDA: CÆ¡ quan Háº£i quan = 47D3", 74.0);
            if !self.field_has_value(form, "CÆ¡ quan Háº£i quan:", 0)? {
                self.set_field(form, "CÆ¡ quan Háº£i quan:", "47D3", 0)?;
                self.press_tab()?;
            }

            // Patch 37.41: PhÃ¢n loáº¡i cÃ¡ nhÃ¢n/tá»• chá»©c (máº·c Ä‘á»‹nh "4" theo spec)
            progress("IDA: PhÃ¢n loáº¡i cÃ¡ nhÃ¢n/tá»• chá»©c = 4", 75.0);
            if let Err(e) = self.set_field(form, "PhÃ¢n loáº¡i cÃ¡ nhÃ¢n/tá»• chá»©c:", "4", 0) {
                ui_log(LogLevel::Warn, format!("â­  Skip 'PhÃ¢n loáº¡i cÃ¡ nhÃ¢n/tá»• chá»©c:': {}", e));
            }

            progress("IDA: MÃ£ bá»™ pháº­n xá»­ lÃ½ tá» khai = 00", 76.0);
            self.set_field(form, "MÃ£ bá»™ pháº­n xá»­ lÃ½ tá» khai:", "00", 0)?;

            progress("IDA: MÃ£ hiá»‡u phÆ°Æ¡ng thá»©c váº­n chuyá»ƒn = 1", 77.0);
            self.set_field(form, "MÃ£ hiá»‡u phÆ°Æ¡ng thá»©c váº­n chuyá»ƒn:", "1", 0)?;

            self.check_stopped()?;

            // â”€â”€ NhÃ³m 2: NgÆ°á»i xuáº¥t kháº©u (SAMTEC, INC. â€” US HQ) â”€â”€
            progress("IDA: NgÆ°á»i xuáº¥t kháº©u TÃªn", 78.0);
            self.set_field_in_section(form, "NgÆ°á»i xuáº¥t kháº©u", "TÃªn:", 0, &data.nguoi_nk_ten)?;

            progress("IDA: NgÆ°á»i xuáº¥t kháº©u Äá»‹a chá»‰", 79.0);
            // Äá»‹a chá»‰ 4 Ã´ â€” layout: hÃ ng 1 (Ã´1|Ã´2), hÃ ng 2 (Ã´3|Ã´4)
            if let Some(a1) = &data.nguoi_nk_diachi_1 {
                self.set_field_in_section(form, "NgÆ°á»i xuáº¥t kháº©u", "Äá»‹a chá»‰:", 0, a1)?;
            }
            if let Some(a2) = &data.nguoi_nk_diachi_2 {
                self.set_field_in_section(form, "NgÆ°á»i xuáº¥t kháº©u", "Äá»‹a chá»‰:", 1, a2)?;
            }
            // Patch 37.41: a3+a4 â€” snapshot locator Ä‘Ã´i khi khÃ´ng index-ed nÃªn Tab tá»« a2 sang.
            if data.nguoi_nk_diachi_3.is_some() || data.nguoi_nk_diachi_4.is_some() {
                self.press_tab()?;
                if let Some(a3) = &data.nguoi_nk_diachi_3 { self.send_text(a3)?; }
                self.press_tab()?;
                if let Some(a4) = &data.nguoi_nk_diachi_4 { self.send_text(a4)?; }
                self.press_tab()?;
            }

            progress(&format!("IDA: NgÆ°á»i xuáº¥t kháº©u MÃ£ nÆ°á»›c = {}", data.nguoi_nk_ma_nuoc), 80.0);
            self.set_field_in_section(form, "NgÆ°á»i xuáº¥t kháº©u", "MÃ£ nÆ°á»›c:", 0, &data.nguoi_nk_ma_nuoc)?;
            self.press_tab()?; // Tab â†’ tÃªn nÆ°á»›c tá»± fill (U.S.A) á»Ÿ Ã´ káº¿ bÃªn

            self.check_stopped()?;
        }

        // â”€â”€ NhÃ³m 3: Váº­n Ä‘Æ¡n â”€â”€
        if !skip_to_hoa_don && !skip_to_dsh {
            progress("IDA: Váº­n Ä‘Æ¡n â€” Sá»‘ váº­n Ä‘Æ¡n (dÃ²ng 1)", 82.0);

            // Patch 37.43: Label "Sá»‘ váº­n Ä‘Æ¡n:" lÃ  label ROW Ä‘áº§u, cÃ²n edit náº±m trong
            // Báº¢NG 5 dÃ²ng BÃŠN DÆ¯á»šI (layout vertical, khÃ´ng pháº£i label-right-edit).
            // find_edit_after_label (bÃªn pháº£i) fail â†’ dÃ¹ng find_edit_below_label.
            //
            // Nháº­p vÃ o dÃ²ng 1 cá»§a báº£ng (n=0 = edit Ä‘áº§u tiÃªn theo y tÄƒng dáº§n, x tÄƒng dáº§n
            // â†’ Ã´ Sá»‘ váº­n Ä‘Æ¡n dÃ²ng 1, cá»™t 1).
            self.set_field_below_label(form, "Sá»‘ váº­n Ä‘Æ¡n:", &data.so_van_don, 0)?;

            // Sá»‘ lÆ°á»£ng kiá»‡n + Tá»•ng trá»ng lÆ°á»£ng (VB6 masked numeric â†’ keyboard typing)
            self.set_field_masked(form, "Sá»‘ lÆ°á»£ng kiá»‡n:", &data.so_kien.to_string(), 0)?;
            // Patch 37.49: Tab sang Ã´ Ä‘Æ¡n vá»‹ thá»© 2 (bÃªn pháº£i Sá»‘ lÆ°á»£ng kiá»‡n) + type "PK" (giá»‘ng XK)
            self.press_tab()?;
            for ch in "PK".chars() { send_char(ch)?; }
            let gw = flight_rules::format_truncate_1(data.tong_trong_luong_kg);
            self.set_field_masked(form, "Tá»•ng trá»ng lÆ°á»£ng hÃ ng (Gross):", &gw, 0)?;
            // Patch 37.49: Tab sang Ã´ Ä‘Æ¡n vá»‹ thá»© 2 (bÃªn pháº£i Gross) + type "KGM" (giá»‘ng XK)
            self.press_tab()?;
            for ch in "KGM".chars() { send_char(ch)?; }

            // MÃ£ Ä‘á»‹a Ä‘iá»ƒm lÆ°u kho â€” AI cÃ³ thá»ƒ tráº£ "06DSED1", fallback "47D3RD3"
            let luu_kho = data.dia_diem_luu_kho.as_deref()
                .filter(|s| !s.is_empty()).unwrap_or("47D3RD3");
            self.set_field(form, "MÃ£ Ä‘á»‹a Ä‘iá»ƒm lÆ°u kho hÃ ng chá» thÃ´ng quan dá»± kiáº¿n:", luu_kho, 0)?;
            self.press_tab()?;

            // PhÆ°Æ¡ng tiá»‡n váº­n chuyá»ƒn (Ã´ thá»© 2, n=1).
            // NHáº¬P KHáº¨U: láº¥y TRá»°C TIáº¾P mÃ£ trÃªn ThÃ´ng bÃ¡o hÃ ng Ä‘áº¿n (KHÃ”NG format `/{DDMMM}`).
            // Rule `{flight_code}/{DDMMM}` (phuong_tien_vc_ida) CHá»ˆ dÃ¹ng cho XUáº¤T KHáº¨U.
            let flight_code = data.phuong_tien_vc.as_deref().unwrap_or("").trim();
            if !flight_code.is_empty() {
                progress(&format!("PhÆ°Æ¡ng tiá»‡n VC (NK, trá»±c tiáº¿p) = {}", flight_code), 83.0);
                if let Err(e) = self.set_field(form, "PhÆ°Æ¡ng tiá»‡n váº­n chuyá»ƒn:", flight_code, 1) {
                    ui_log(LogLevel::Warn, format!("â­  Skip 'PhÆ°Æ¡ng tiá»‡n váº­n chuyá»ƒn:': {}", e));
                }
            }

            // NgÃ y hÃ ng Ä‘áº¿n (dd/MM/yyyy)
            if let Some(nhd) = &data.ngay_hang_den {
                if let Err(e) = self.set_field(form, "NgÃ y hÃ ng Ä‘áº¿n:", nhd, 0) {
                    ui_log(LogLevel::Warn, format!("â­  Skip 'NgÃ y hÃ ng Ä‘áº¿n:': {}", e));
                }
            }

            // Äá»‹a Ä‘iá»ƒm dá»¡ hÃ ng â€” AI thÆ°á»ng tráº£ "VNSGN"
            let do_hang = data.dia_diem_do_hang.as_deref()
                .filter(|s| !s.is_empty()).unwrap_or("VNSGN");
            self.set_field(form, "Äá»‹a Ä‘iá»ƒm dá»¡ hÃ ng:", do_hang, 0)?;
            self.press_tab()?;

            // Äá»‹a Ä‘iá»ƒm xáº¿p hÃ ng â€” AI thÆ°á»ng tráº£ "MYJHB" (from AWB route)
            if let Some(xh) = data.dia_diem_xep_hang.as_deref().filter(|s| !s.is_empty()) {
                self.set_field(form, "Äá»‹a Ä‘iá»ƒm xáº¿p hÃ ng:", xh, 0)?;
                self.press_tab()?;
            }

            self.check_stopped()?;
        }

        // â•â•â•â•â•â•â•â•â•â•â•â•â•â•â• TAB 2: ThÃ´ng tin chung 2 â•â•â•â•â•â•â•â•â•â•â•â•â•â•â•
        if !skip_to_dsh {
            progress("IDA: Chuyá»ƒn tab ThÃ´ng tin chung 2", 84.0);
            self.switch_to_tab(form, "ThÃ´ng tin chung 2")?;
            self.sleep_interruptible(500)?;

            // Patch 37.63.54 (Phase #10): User confirm field "MÃ£ vÄƒn báº£n phÃ¡p quy khÃ¡c"
            // (á»Ÿ section "ThÃ´ng tin vÄƒn báº£n vÃ  giáº¥y phÃ©p" Ä‘áº§u tab TTC2) lÃ  dropdown cÃ³
            // validation â€” máº·c Ä‘á»‹nh cáº§n nháº­p "MO" + Tab Ä‘á»ƒ autocomplete chá»n Ä‘Ãºng.
            // Field cÃ³ 5 slot (giá»‘ng Giáº¥y phÃ©p), chá»‰ nháº­p slot Äáº¦U (n=0).
            progress("IDA: MÃ£ vÄƒn báº£n phÃ¡p quy khÃ¡c = MO", 85.0);
            if let Err(e) = (|| -> Result<()> {
                self.set_field_masked(form, "MÃ£ vÄƒn báº£n phÃ¡p quy khÃ¡c:", "MO", 0)?;
                self.press_tab()?;
                thread::sleep(Duration::from_millis(150));
                Ok(())
            })() {
                ui_log(LogLevel::Warn, format!("â­  Skip 'MÃ£ vÄƒn báº£n phÃ¡p quy khÃ¡c:': {}", e));
            }

            // â”€â”€ NhÃ³m 4: HÃ³a Ä‘Æ¡n thÆ°Æ¡ng máº¡i â”€â”€
            progress("IDA: HÃ³a Ä‘Æ¡n thÆ°Æ¡ng máº¡i", 86.0);
            // Patch 37.63.50 (Phase #6): User confirm set_dropdown_field khÃ´ng chá»n
            // Ä‘Æ°á»£c dropdown nÃ y. LÃ½ do: IDA autocomplete match theo TEXT HIá»‚N THá»Š
            // (vd "HÃ³a Ä‘Æ¡n thÆ°Æ¡ng máº¡i"), khÃ´ng match theo CODE ('A'). Type 'A' â†’
            // khÃ´ng khá»›p item nÃ o â†’ VB6 LostFocus clear. Type 'H' â†’ match
            // "HÃ³a Ä‘Æ¡n thÆ°Æ¡ng máº¡i" â†’ autocomplete select â†’ underlying value 'A'.
            // Flow Ä‘Ãºng: focus_click input â†’ type 'H' â†’ Tab trigger commit.
            // set_field_masked Ä‘Ã£ cÃ³ focus_click + type keyboard, cáº§n thÃªm Tab riÃªng.
            self.set_field_masked(form, "PhÃ¢n loáº¡i hÃ¬nh thá»©c hÃ³a Ä‘Æ¡n:", "H", 0)?;
            self.press_tab()?;
            thread::sleep(Duration::from_millis(200)); // settle autocomplete commit
            self.set_field(form, "Sá»‘ hÃ³a Ä‘Æ¡n:", &data.so_hoa_don, 0)?;

            // NgÃ y phÃ¡t hÃ nh = ngÃ y hÃ³a Ä‘Æ¡n (SCI Ship Date, dd/MM/yyyy)
            if let Some(npl) = &data.ngay_hoa_don {
                if let Err(e) = self.set_field(form, "NgÃ y phÃ¡t hÃ nh:", npl, 0) {
                    ui_log(LogLevel::Warn, format!("â­  Skip 'NgÃ y phÃ¡t hÃ nh:': {}", e));
                }
            }

            // Patch 37.63.51 (Phase #7): 3 field dropdown IDA bá»‹ ECUS5 validate Ã´ cam
            // (log 16:36 user confirm). CÃ¹ng pattern vá»›i "PhÃ¢n loáº¡i hÃ¬nh thá»©c hÃ³a Ä‘Æ¡n":
            // VB6 dropdown cÃ³ validation, ValuePattern set_value bá»‹ clear sau LostFocus.
            // Fix: focus_click + keyboard type code + Tab trigger commit.
            self.set_field_masked(form, "PhÆ°Æ¡ng thá»©c thanh toÃ¡n:", "TTR", 0)?;
            self.press_tab()?;
            thread::sleep(Duration::from_millis(150));

            // Patch 37.63.53 (Phase #9): User confirm "MÃ£ phÃ¢n loáº¡i giÃ¡ hÃ³a Ä‘Æ¡n" IDA
            // cÅ©ng lÃ  dropdown cÃ³ validation (giá»‘ng 3 field kia). set_field ValuePattern
            // "A" bá»‹ clear sau LostFocus. Fix: keyboard type + Tab.
            self.set_field_masked(form, "MÃ£ phÃ¢n loáº¡i giÃ¡ hÃ³a Ä‘Æ¡n:", "A", 0)?;
            self.press_tab()?;
            thread::sleep(Duration::from_millis(150));

            self.set_field_masked(form, "Äiá»u kiá»‡n giÃ¡ hÃ³a Ä‘Æ¡n:", &data.dieu_kien_gia, 0)?;
            self.press_tab()?;
            thread::sleep(Duration::from_millis(150));

            // Patch 37.46: VB6 masked numeric field â†’ dÃ¹ng keyboard typing giá»‘ng XK Ä‘á»ƒ trÃ¡nh ValuePattern false success
            self.set_field_number_masked(form, "Tá»•ng trá»‹ giÃ¡ hÃ³a Ä‘Æ¡n:", data.tong_tri_gia_hd)?;

            self.set_field_masked(form, "MÃ£ Ä‘á»“ng tiá»n cá»§a hÃ³a Ä‘Æ¡n:", &data.ma_dong_tien_hd, 0)?;
            self.press_tab()?;
            thread::sleep(Duration::from_millis(150));
            // Patch 37.63.52 (Phase #8): Sau khi set MÃ£ Ä‘á»“ng tiá»n IDA, VB6 hiá»‡n popup
            // "Báº¡n cÃ³ muá»‘n sá»­a táº¥t cáº£ cÃ¡c nguyÃªn tá»‡ trÃªn dÃ²ng hÃ ng cá»§a tá» khai theo
            // mÃ£ nguyÃªn tá»‡ hÃ³a Ä‘Æ¡n khÃ´ng?" (Yes/No). User confirm: luÃ´n YES.
            // DEFAULT_RULES Ä‘Ã£ thÃªm rule match "muá»‘n sá»­a táº¥t cáº£ cÃ¡c nguyÃªn tá»‡" â†’ ClickYes.
            // Patch 37.63.55 (Phase #11): TÄƒng timeout 2s â†’ 5s. Popup cÃ³ thá»ƒ xuáº¥t hiá»‡n
            // sau 2-3s (VB6 lookup mÃ£ nguyÃªn tá»‡ cháº­m). 2s Ä‘Ã´i khi miss â†’ popup cháº·n
            // field káº¿ tiáº¿p. 5s Ä‘á»§ buffer. Náº¿u váº«n miss, retry 1 láº§n sau 500ms sleep.
            let handled = dialog::handle_all_popups(&self.uia, 5_000)
                .map(|v| !v.is_empty()).unwrap_or(false);
            if !handled {
                // Popup cÃ³ thá»ƒ trá»… hÆ¡n â€” chá» thÃªm 500ms + retry
                thread::sleep(Duration::from_millis(500));
                let _ = dialog::handle_all_popups(&self.uia, 2_000);
            }

            self.check_stopped()?;

            // â”€â”€ NhÃ³m 5: Tá» khai trá»‹ giÃ¡ â”€â”€
            progress("IDA: Tá» khai trá»‹ giÃ¡ â€” MÃ£ phÃ¢n loáº¡i = 7", 90.0);
            self.set_field(form, "MÃ£ phÃ¢n loáº¡i khai trá»‹ giÃ¡:", "7", 0)?;

            // Chi tiáº¿t khai trá»‹ giÃ¡: "ÄÄBT: 47D3RD3. Má»›i 100%. Ship from: {ship_from_short}"
            let ship_from = data.ship_from_short.as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("(unknown)");
            let chi_tiet = format!(
                "ÄÄBT: 47D3RD3. Má»›i 100%. Ship from: {}",
                ship_from
            );
            progress("IDA: Chi tiáº¿t khai trá»‹ giÃ¡", 91.0);
            if let Err(e) = self.set_field(form, "Chi tiáº¿t khai trá»‹ giÃ¡:", &chi_tiet, 0) {
                ui_log(LogLevel::Warn, format!("â­  Skip 'Chi tiáº¿t khai trá»‹ giÃ¡:': {}", e));
            }

            // â”€â”€ NhÃ³m 6: ThÃ´ng tin váº­n chuyá»ƒn (scroll xuá»‘ng) â”€â”€
            progress("IDA: ThÃ´ng tin váº­n chuyá»ƒn", 92.0);

            // Patch 37.56: NK flow (user confirm 22/12 19:03):
            //  - TrÆ°á»›c Ä‘Ã¢y dÃ¹ng `ngay_khoi_hanh` (=hang_den + 3) cho "NgÃ y khá»Ÿi hÃ nh váº­n chuyá»ƒn"
            //    â†’ sai. NK pháº£i dÃ¹ng ngÃ y hÃ ng Ä‘áº¿n trá»±c tiáº¿p.
            //  - Thiáº¿u HOÃ€N TOÃ€N field "NgÃ y dá»± kiáº¿n Ä‘áº¿n" (Ã´ CAM thá»© 2 trong popup lá»—i).
            //  - Popup "Báº¡n khÃ´ng thá»ƒ ghi dá»¯ liá»‡u. Do Ä‘ang cÃ³ 2 Ã´ dá»¯ liá»‡u nháº­p liá»‡u chÆ°a Ä‘Ãºng
            //    quy Ä‘á»‹nh" = 2 field nÃ y rá»—ng (áº£nh 1 user gá»­i).
            //
            // Mirror strategy cá»§a process_export: typo variant â†’ fuzzy â†’ geometry fallback,
            // dÃ¹ng set_field_masked (keyboard, trÃ¡nh VB6 ValuePattern false success trÃªn date).
            let ngay_hd = data.ngay_hang_den.as_deref().unwrap_or("");

            // Field 1: "NgÃ y khá»Ÿi hÃ nh váº­n chuyá»ƒn:" = ngÃ y hÃ ng Ä‘áº¿n
            // VB6 TYPO: Name thá»±c lÃ  "NgÃ y khá»i hÃ nh váº­n chuyá»ƒn:" (á» khÃ´ng pháº£i á»Ÿ) â€” giá»‘ng process_export patch 37.5
            if !ngay_hd.is_empty() {
                let mut nkh_done = false;
                for variant in ["NgÃ y khá»i hÃ nh váº­n chuyá»ƒn:", "NgÃ y khá»Ÿi hÃ nh váº­n chuyá»ƒn:"] {
                    if self.set_field_masked(form, variant, ngay_hd, 0).is_ok() {
                        ui_log(LogLevel::Success, format!(
                            "[IDA/Váº­n chuyá»ƒn] NgÃ y KH VC = '{}' set qua exact '{}'", ngay_hd, variant));
                        nkh_done = true;
                        break;
                    }
                }
                if !nkh_done {
                    // Fuzzy: bá» "khá»i/khá»Ÿi" Ä‘á»ƒ match cáº£ 2 cÃ¡ch viáº¿t
                    if self.set_field_masked_fuzzy(form, "hÃ nh váº­n chuyá»ƒn", ngay_hd, 0).is_ok() {
                        ui_log(LogLevel::Success, format!(
                            "[IDA/Váº­n chuyá»ƒn] NgÃ y KH VC = '{}' set qua fuzzy 'hÃ nh váº­n chuyá»ƒn'", ngay_hd));
                        nkh_done = true;
                    }
                }
                if !nkh_done {
                    ui_log(LogLevel::Warn,
                        "â­  Skip 'NgÃ y khá»Ÿi hÃ nh váº­n chuyá»ƒn:' (IDA) â€” táº¥t cáº£ variant fail".to_string());
                }
            } else {
                ui_log(LogLevel::Warn,
                    "â­  Skip 'NgÃ y khá»Ÿi hÃ nh váº­n chuyá»ƒn:' (IDA) â€” data.ngay_hang_den rá»—ng".to_string());
            }

            // Field 2 (code): "Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch cho váº­n chuyá»ƒn báº£o thuáº¿:" = "47D3RD3"
            let diadiem_set = self.set_field(form,
                "Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch cho váº­n chuyá»ƒn báº£o thuáº¿:", "47D3RD3", 0).is_ok()
                || self.set_field_fuzzy(form,
                    "Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch cho váº­n chuyá»ƒn báº£o thuáº¿", "47D3RD3", 0).is_ok();
            if !diadiem_set {
                ui_log(LogLevel::Warn, "â­  Skip 'Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch...' (IDA)".to_string());
            }

            // Field 3 (date): "NgÃ y dá»± kiáº¿n Ä‘áº¿n" = ngÃ y hÃ ng Ä‘áº¿n
            // Layout: [code 47D3RD3] [mÃ´ táº£ auto CCHQ LONG THANH NV3] [... button] [date edit "/ /"]
            // Date edit náº±m á»Ÿ n=2 (sau code + desc) hoáº·c n=3 (náº¿u cÃ³ button). Thá»­ cáº£ 2, fallback n=1.
            // Mirror process_export patch 37.3.
            if !ngay_hd.is_empty() && diadiem_set {
                let mut date_set = false;
                for n in [2usize, 3, 1] {
                    if self.set_field_masked_fuzzy(form,
                        "Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch cho váº­n chuyá»ƒn báº£o thuáº¿", ngay_hd, n).is_ok()
                    {
                        ui_log(LogLevel::Success, format!(
                            "[IDA/Váº­n chuyá»ƒn] NgÃ y dá»± kiáº¿n Ä‘áº¿n = '{}' set á»Ÿ n={}", ngay_hd, n));
                        date_set = true;
                        break;
                    }
                }
                if !date_set {
                    ui_log(LogLevel::Warn,
                        "â­  Skip 'NgÃ y dá»± kiáº¿n Ä‘áº¿n' (IDA) â€” locate fail (n=1,2,3 Ä‘á»u fail)".to_string());
                }
            }

            // â”€â”€ NhÃ³m 7: Pháº§n ghi chÃº (ThÃ´ng tin khÃ¡c) â”€â”€
            progress("IDA: Pháº§n ghi chÃº", 93.0);
            let ghi_chu = "Giao hÃ ng táº¡i nhÃ  xÆ°á»Ÿng sá»‘ 72 cá»§a cty Samtec Viá»‡t Nam";
            if let Err(e) = self.set_field(form, "Pháº§n ghi chÃº:", ghi_chu, 0) {
                ui_log(LogLevel::Warn, format!("â­  Skip 'Pháº§n ghi chÃº:': {}", e));
            }

            self.check_stopped()?;
        }

        // â•â•â•â•â•â•â•â•â•â•â•â•â•â•â• TAB 3: Danh sÃ¡ch hÃ ng â•â•â•â•â•â•â•â•â•â•â•â•â•â•â•
        // Patch 37.63.45: TrÆ°á»›c Ä‘Ã¢y khi xlsx_path=None thÃ¬ SILENT SKIP â†’ tá» khai NK trá»‘ng
        // hÃ ng (BUG C). Giá»: worker.rs Ä‘Ã£ fail-fast náº¿u thiáº¿u xlsx. NhÆ°ng váº«n giá»¯ Option
        // check á»Ÿ Ä‘Ã¢y (phÃ²ng path qua start_step custom). Log Warn rÃµ rÃ ng náº¿u skip.
        if let Some(xlsx) = xlsx_path {
            progress("IDA: Chuyá»ƒn tab Danh sÃ¡ch hÃ ng â€” Import Excel", 94.0);
            self.switch_to_tab(form, "Danh sÃ¡ch hÃ ng")?;
            self.sleep_interruptible(500)?;
            self.import_hang_from_excel(form, xlsx)?;

            // Quay láº¡i Tab 1 trÆ°á»›c khi Ghi
            progress("IDA: Quay láº¡i ThÃ´ng tin chung", 97.0);
            self.switch_to_tab(form, "ThÃ´ng tin chung")?;
            self.sleep_interruptible(300)?;
        } else {
            ui_log(LogLevel::Warn,
                "âš  [IDA] xlsx_path=None â†’ Bá»Ž QUA tab 'Danh sÃ¡ch hÃ ng'. Tá» khai NK sáº½ KHÃ”NG cÃ³ dÃ²ng hÃ ng nÃ o. \
                 NguyÃªn nhÃ¢n thÆ°á»ng gáº·p: folder NK thiáº¿u file 'HANG NHAP_<MÃ£ loáº¡i hÃ¬nh>_*.xlsx'. \
                 Kiá»ƒm tra láº¡i file upload + retry.".to_string());
        }

        self.check_stopped()?;

        // â•â•â•â•â•â•â•â•â•â•â•â•â•â•â• Ghi â•â•â•â•â•â•â•â•â•â•â•â•â•â•â•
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
        // Patch 37.63.46: sleep 2000â†’400ms. handle_post_action_popup bÃªn dÆ°á»›i Ä‘Ã£ poll
        // 100ms (xem wait_and_click_ok_popup) â€” sleep cá»©ng 2s trÆ°á»›c nÃ³ lÃ  dead wait.
        // 400ms Ä‘á»§ Ä‘á»ƒ VB6 báº¯t Ä‘áº§u validate + show popup.
        self.sleep_interruptible(400)?;
        // Patch 37.45: v268 popup "ÄÃ£ ghi xong" cÃ³ nÃºt OK â†’ click OK; v264 giá»¯ handle_all_popups.
        let t_popup = std::time::Instant::now();
        let popups = self.handle_post_action_popup(30_000)?;
        timing::record_step("handle_post_action_popup", "Dialog.DaGhi", StepKind::Wait,
            t_popup.elapsed().as_millis(), true,
            &format!("handled={}", popups.len()));

        // Phase #11: In TK + Cáº®T file tá» khai vá» folder invoice, TRÆ¯á»šC khi TK Má»›i.
        let tokhai_file = self.print_and_collect_tokhai(form, xlsx_path, FlowType::Import);

        // Phase #27/#28: Ä‘á»c STT tá» khai NK sau In TK. NGUYÃŠN NHÃ‚N export Ä‘á»c Ä‘Æ°á»£c cÃ²n import
        // khÃ´ng: export CUá»˜N FORM LÃŠN Äáº¦U trÆ°á»›c khi Ä‘á»c (scroll_form_to_top), vÃ¬ Ã´ STT náº±m á»Ÿ
        // TRÃŠN CÃ™NG form â€” sau khi Ä‘iá»n + In TK form Ä‘ang cuá»™n xuá»‘ng â†’ Ã´ STT bá»‹ khuáº¥t â†’ khÃ´ng
        // Ä‘á»c Ä‘Æ°á»£c. LÃ m Y Há»†T export: cuá»™n lÃªn Ä‘áº§u + chá» rá»“i má»›i Ä‘á»c.
        self.scroll_form_to_top(form);
        let _ = self.sleep_interruptible(300);
        let so_to_khai = self.read_so_to_khai(form);
        if let Some(ref s) = so_to_khai {
            ui_log(LogLevel::Success, format!("[import] STT tá» khai = {}", s));
        } else {
            use crate::models::ui_log_info;
            ui_log_info("[import] ChÆ°a Ä‘á»c Ä‘Æ°á»£c STT tá» khai NK sau In TK (Ä‘Ã£ scroll lÃªn Ä‘áº§u)");
        }

        progress("HoÃ n táº¥t â€” thá»±c hiá»‡n hÃ nh Ä‘á»™ng cuá»‘i", 99.0);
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
        // Patch 37.10: Block user keyboard+mouse khi Ä‘ang thao tÃ¡c.
        let _input_guard = InputBlockGuard::new();

        let carrier = Carrier::from_str(&data.carrier);

        // Patch 37.62: Táº¥t cáº£ date field cá»§a EXPORT dÃ¹ng ngay_hoa_don (shipment_date
        // tá»« JSON invoice) thay vÃ¬ today. Fallback today náº¿u JSON khÃ´ng cÃ³ ngay_hoa_don.
        let shipment_date: String = data.ngay_hoa_don.as_ref()
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .unwrap_or_else(flight_rules::today_ddmmyyyy);
        ui_log_info(format!("[export] shipment_date (tá»« JSON ngay_hoa_don) = '{}'", shipment_date));

        // Step ordering cho Export: Full â†’ VanDon â†’ HoaDon â†’ VanChuyen â†’ DanhSachHang â†’ Ghi
        let skip_to_van_don = matches!(start_step, EcusStartStep::VanDon);
        let skip_to_hoa_don = matches!(start_step, EcusStartStep::HoaDon);
        let skip_to_van_chuyen = matches!(start_step, EcusStartStep::VanChuyen);
        let skip_to_dsh = matches!(start_step, EcusStartStep::DanhSachHang);

        // â”€â”€ NhÃ³m 1: MÃ£ loáº¡i hÃ¬nh + Háº£i quan + NgÆ°á»i NK (skip náº¿u start >= VanDon) â”€â”€
        if !skip_to_van_don && !skip_to_hoa_don && !skip_to_van_chuyen && !skip_to_dsh {
            // Patch 37.26: Bá» scroll phÃ²ng vá»‡ á»Ÿ Ä‘Ã¢y (dÆ°) â€” invoice Ä‘áº§u má»Ÿ form Ä‘Ã£ á»Ÿ
            // Ä‘á»‰nh; invoice sau Ä‘Ã£ Ä‘Æ°á»£c NewDeclaration (TK Má»›i) scroll lÃªn trÆ°á»›c Ä‘Ã³.
            progress("MÃ£ loáº¡i hÃ¬nh = E42", 72.0);
            self.set_field(form, "MÃ£ loáº¡i hÃ¬nh:", "E42", 0)?;
            self.press_tab()?;

            progress("MÃ£ phÃ¢n loáº¡i hÃ ng hÃ³a = F", 73.0);
            self.set_field_with_f2(form, "MÃ£ phÃ¢n loáº¡i hÃ ng hÃ³a:", "F")?;

            progress("CÆ¡ quan Háº£i quan = 47D3", 74.0);
            if !self.field_has_value(form, "CÆ¡ quan Háº£i quan:", 0)? {
                self.set_field(form, "CÆ¡ quan Háº£i quan:", "47D3", 0)?;
                self.press_tab()?;
            }

            progress("MÃ£ bá»™ pháº­n xá»­ lÃ½ tá» khai = 00", 75.0);
            self.set_field(form, "MÃ£ bá»™ pháº­n xá»­ lÃ½ tá» khai:", "00", 0)?;

            progress("MÃ£ hiá»‡u phÆ°Æ¡ng thá»©c váº­n chuyá»ƒn = 1", 76.0);
            self.set_field(form, "MÃ£ hiá»‡u phÆ°Æ¡ng thá»©c váº­n chuyá»ƒn:", "1", 0)?;

            // Patch 37.62: Bá» nháº­p 'NgÃ y khai bÃ¡o (dá»± kiáº¿n)' theo yÃªu cáº§u user.
            // ECUS5 tá»± fill máº·c Ä‘á»‹nh hÃ´m nay â€” khÃ´ng cáº§n tool set.

            self.check_stopped()?;

            progress("NgÆ°á»i nháº­p kháº©u", 78.0);
            self.set_field_in_section(form, "NgÆ°á»i nháº­p kháº©u", "TÃªn:", 0, &data.nguoi_nk_ten)?;
            if let Some(a1) = &data.nguoi_nk_diachi_1 {
                self.set_field_in_section(form, "NgÆ°á»i nháº­p kháº©u", "Äá»‹a chá»‰:", 0, a1)?;
            }
            if let Some(a2) = &data.nguoi_nk_diachi_2 {
                self.set_field_in_section(form, "NgÆ°á»i nháº­p kháº©u", "Äá»‹a chá»‰:", 1, a2)?;
            }
            // Patch 35: Äá»‹a chá»‰ dÃ²ng 2 (a3=city/state, a4=country) â€” Tab tá»« a2 sang.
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
            self.set_field_in_section(form, "NgÆ°á»i nháº­p kháº©u", "MÃ£ nÆ°á»›c:", 0, &data.nguoi_nk_ma_nuoc)?;
            self.press_tab()?;

            self.check_stopped()?;
        } // end nhÃ³m 1

        // â”€â”€ NhÃ³m 2: Váº­n Ä‘Æ¡n (skip náº¿u start >= HoaDon) â”€â”€
        if !skip_to_hoa_don && !skip_to_van_chuyen && !skip_to_dsh {
        progress("Váº­n Ä‘Æ¡n", 82.0);
        self.set_field(form, "Sá»‘ váº­n Ä‘Æ¡n:", &data.so_van_don, 0)?;
        // Sá»‘ lÆ°á»£ng kiá»‡n + Tá»•ng trá»ng lÆ°á»£ng lÃ  VB6 masked numeric â†’ keyboard
        self.set_field_masked(form, "Sá»‘ lÆ°á»£ng kiá»‡n:", &data.so_kien.to_string(), 0)?;
        // Patch 35: Tab sang Ã´ PK (unit dropdown) + type "PK"
        self.press_tab()?;
        for ch in "PK".chars() { send_char(ch)?; }
        let gw = flight_rules::format_truncate_1(data.tong_trong_luong_kg);
        self.set_field_masked(form, "Tá»•ng trá»ng lÆ°á»£ng hÃ ng (Gross):", &gw, 0)?;
        // Patch 35: Tab sang Ã´ KGM (unit dropdown) + type "KGM"
        self.press_tab()?;
        for ch in "KGM".chars() { send_char(ch)?; }
        self.set_field(form, "MÃ£ Ä‘á»‹a Ä‘iá»ƒm lÆ°u kho hÃ ng chá» thÃ´ng quan dá»± kiáº¿n:", "47D3RD3", 0)?;
        self.press_tab()?;
        self.set_field(form, "Äá»‹a Ä‘iá»ƒm nháº­n hÃ ng cuá»‘i cÃ¹ng:", "CAZZZ", 0)?;
        self.press_tab()?;
        self.set_field(form, "Äá»‹a Ä‘iá»ƒm xáº¿p hÃ ng:", "VNSGN", 0)?;
        self.press_tab()?;

        if let Some(flight) = flight_rules::flight_code_today(carrier) {
            if let Err(e) = self.set_field(form, "PhÆ°Æ¡ng tiá»‡n váº­n chuyá»ƒn:", &flight, 1) {
                ui_log(LogLevel::Warn, format!("â­  Skip 'PhÆ°Æ¡ng tiá»‡n váº­n chuyá»ƒn:': {}", e));
            }
        }

        // Patch 37.62.1: REVERT 'NgÃ y hÃ ng Ä‘i dá»± kiáº¿n' vá» today â€” ECUS validate
        // "ko thá»ƒ sau ngÃ y hiá»‡n táº¡i", shipment_date cÃ³ thá»ƒ trong tÆ°Æ¡ng lai â†’ fail.
        // CÃ¡c date khÃ¡c (NgÃ y phÃ¡t hÃ nh, NgÃ y khá»i hÃ nh váº­n chuyá»ƒn, NgÃ y dá»± kiáº¿n Ä‘áº¿n)
        // váº«n dÃ¹ng shipment_date nhÆ° user yÃªu cáº§u.
        if let Err(e) = self.set_field(form, "NgÃ y hÃ ng Ä‘i dá»± kiáº¿n:", &flight_rules::today_ddmmyyyy(), 0) {
            ui_log(LogLevel::Warn, format!("â­  Skip 'NgÃ y hÃ ng Ä‘i dá»± kiáº¿n:': {}", e));
        }

        let ky_hieu = flight_rules::ky_hieu_so_hieu(
            &data.ship_to_company,
            data.tong_trong_luong_kg,
            data.freight,
            &data.ma_dong_tien_hd,
        );
        self.set_field(form, "KÃ½ hiá»‡u vÃ  sá»‘ hiá»‡u:", &ky_hieu, 0)?;

            self.check_stopped()?;
        } // end nhÃ³m 2 (Váº­n Ä‘Æ¡n)

        // â”€â”€ NhÃ³m 3: HÃ³a Ä‘Æ¡n (skip náº¿u start >= VanChuyen) â”€â”€
        if !skip_to_van_chuyen && !skip_to_dsh {
        progress("HÃ³a Ä‘Æ¡n", 86.0);
        // Patch 35: combobox + numeric masked â†’ keyboard
        self.set_field_masked(form, "PhÃ¢n loáº¡i hÃ¬nh thá»©c hÃ³a Ä‘Æ¡n:", "A", 0)?;
        self.set_field(form, "Sá»‘ hÃ³a Ä‘Æ¡n:", &data.so_hoa_don, 0)?;
        // Patch 37.62: dÃ¹ng shipment_date (tá»« JSON) thay today
        self.set_field_masked(form, "NgÃ y phÃ¡t hÃ nh:", &shipment_date, 0)?;
        self.set_field(form, "PhÆ°Æ¡ng thá»©c thanh toÃ¡n:", "TTR", 0)?;
        self.set_field(form, "MÃ£ phÃ¢n loáº¡i giÃ¡ hÃ³a Ä‘Æ¡n:", "A", 0)?;
        self.set_field(form, "Äiá»u kiá»‡n giÃ¡ hÃ³a Ä‘Æ¡n:", &data.dieu_kien_gia, 0)?;
        self.set_field_number_masked(form, "Tá»•ng trá»‹ giÃ¡ hÃ³a Ä‘Æ¡n:", data.tong_tri_gia_hd)?;
        self.set_field(form, "MÃ£ Ä‘á»“ng tiá»n cá»§a hÃ³a Ä‘Æ¡n:", &data.ma_dong_tien_hd, 0)?;
        self.set_field_number_masked(form, "Trá»‹ giÃ¡ tÃ­nh thuáº¿:", data.tri_gia_tinh_thue)?;
        // Patch 37.14: MÃ£ Ä‘á»“ng tiá»n trá»‹ giÃ¡ tÃ­nh thuáº¿ â€” dropdown click
        self.set_dropdown_field(form, "MÃ£ Ä‘á»“ng tiá»n trá»‹ giÃ¡ tÃ­nh thuáº¿:", &data.ma_dong_tien_ttt)?;

            self.check_stopped()?;
        } // end nhÃ³m 3 (HÃ³a Ä‘Æ¡n)

        // â”€â”€ NhÃ³m 4: Váº­n chuyá»ƒn (skip náº¿u start == DanhSachHang) â”€â”€
        if !skip_to_dsh {
        progress("Scroll xuá»‘ng cuá»‘i form", 89.0);
        form.invalidate_cache();
        self.scroll_form_to_bottom(form);
        thread::sleep(Duration::from_millis(500));

        progress("ThÃ´ng tin váº­n chuyá»ƒn", 90.0);
        // Patch 37.62: dÃ¹ng shipment_date (tá»« JSON) thay today cho "NgÃ y khá»i hÃ nh
        // váº­n chuyá»ƒn" vÃ  "NgÃ y dá»± kiáº¿n Ä‘áº¿n" (Ã´ thá»© 3 "Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch...").
        let today = shipment_date.clone();

        // Patch 37.5: ECUS5 VB6 label TYPO â€” Name thá»±c trong UIA lÃ 
        // "NgÃ y khá»i hÃ nh váº­n chuyá»ƒn:" (cÃ³ dáº¥u huyá»n 'á»'), KHÃ”NG pháº£i "khá»Ÿi" (dáº¥u há»i 'á»Ÿ').
        // Developer ECUS gÃµ sai chÃ­nh táº£ tiáº¿ng Viá»‡t. User xÃ¡c nháº­n qua Accessibility Insights.
        //
        // Strategy: thá»­ label typo trÆ°á»›c (Ä‘Ãºng vá»›i build hiá»‡n táº¡i), rá»“i thá»­ Ä‘Ãºng chÃ­nh táº£
        // (phÃ²ng khi ThÃ¡i SÆ¡n fix), cuá»‘i cÃ¹ng fuzzy vá»›i substring an toÃ n "hÃ nh váº­n chuyá»ƒn"
        // (bá» pháº§n "khá»i/khá»Ÿi" dá»… typo).
        let mut ngay_kh_done = false;
        for attempt in 0..3 {
            // Thá»© tá»± thá»­: typo exact â†’ Ä‘Ãºng exact â†’ fuzzy an toÃ n
            let variants = [
                "NgÃ y khá»i hÃ nh váº­n chuyá»ƒn:",      // typo tháº­t (ECUS5 2018)
                "NgÃ y khá»Ÿi hÃ nh váº­n chuyá»ƒn:",      // Ä‘Ãºng chÃ­nh táº£ (future-proof)
            ];
            let mut done = false;
            for v in variants {
                if self.set_field_masked(form, v, &today, 0).is_ok() {
                    ui_log(LogLevel::Success,
                        format!("[Váº­n chuyá»ƒn] NgÃ y KH VC set qua exact '{}'", v));
                    done = true;
                    break;
                }
            }
            if !done {
                // Fuzzy: substring khÃ´ng chá»©a "khá»i/khá»Ÿi" â†’ match cáº£ 2 cÃ¡ch viáº¿t
                if self.set_field_masked_fuzzy(form, "hÃ nh váº­n chuyá»ƒn", &today, 0).is_ok() {
                    ui_log(LogLevel::Success,
                        "[Váº­n chuyá»ƒn] NgÃ y KH VC set qua fuzzy 'hÃ nh váº­n chuyá»ƒn'".to_string());
                    done = true;
                }
            }
            if done {
                ngay_kh_done = true;
                break;
            }
            self.scroll_form_to_bottom(form);
            thread::sleep(Duration::from_millis(400));
            ui_log(LogLevel::Warn, format!("[Váº­n chuyá»ƒn] Retry {}/3 cho NgÃ y KH VC", attempt + 1));
        }
        if !ngay_kh_done {
            // Patch 37.4: Geometry fallback â€” dÃ¹ng section header "ThÃ´ng tin váº­n chuyá»ƒn"
            // lÃ m anchor, tÃ¬m Edit Ä‘áº§u tiÃªn ngay dÆ°á»›i section header (trong 80px).
            // "NgÃ y khá»Ÿi hÃ nh váº­n chuyá»ƒn:" thÆ°á»ng lÃ  field Ä‘áº§u tiÃªn cá»§a section.
            if let Ok(sec) = form.find_by_name_exact("ThÃ´ng tin váº­n chuyá»ƒn") {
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
                                        format!("[Váº­n chuyá»ƒn] NgÃ y KH VC set qua geometry (y_gap={})", y_gap));
                                    ngay_kh_done = true;
                                    break;
                                }
                            }
                        }
                    }
                }
            }
            if !ngay_kh_done {
                // Dump labels chá»©a "khá»Ÿi hÃ nh" Ä‘á»ƒ user biáº¿t UIA tree thá»±c sá»± cÃ³ gÃ¬
                ui_log(LogLevel::Warn, "â­  Skip 'NgÃ y khá»Ÿi hÃ nh váº­n chuyá»ƒn:' â€” dump UIA labels Ä‘á»ƒ debug:".to_string());
                self.dump_labels_containing(form, "khá»Ÿi hÃ nh");
            }
        }

        // Patch 37.3: Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch + NgÃ y dá»± kiáº¿n Ä‘áº¿n â€” thá»­ set code + locate date edit.
        //
        // Layout: [code] [mÃ´ táº£ auto-fill] [... button] [date edit "/ /"]
        // Patch 36 Tab-based fail vÃ¬ ValuePattern khÃ´ng set keyboard focus.
        // Patch 37.3: sau set code, thá»­ find_edit_after_label n=1,2,3 Ä‘á»ƒ locate date.
        // Náº¿u táº¥t cáº£ fail â†’ skip, user fill tay.
        if let Some(dc) = flight_rules::delivery_code(carrier) {
            // Set code Ä‘á»‹a Ä‘iá»ƒm (exact rá»“i fuzzy)
            let code_set = self.set_field(form,
                "Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch cho váº­n chuyá»ƒn báº£o thuáº¿:", dc, 0).is_ok()
                || self.set_field_fuzzy(form,
                    "Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch cho váº­n chuyá»ƒn báº£o thuáº¿", dc, 0).is_ok();
            if !code_set {
                ui_log(LogLevel::Warn, "â­  Skip 'Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch...'".to_string());
            } else {
                // Thá»­ tÃ¬m date edit â€” n=1 (desc auto), n=2 hoáº·c n=3 (date)
                let mut date_set = false;
                for n in [2usize, 3, 1] {
                    // Thá»­ set_field_masked vá»›i n (dÃ¹ng keyboard)
                    if self.set_field_masked_fuzzy(form,
                        "Äá»‹a Ä‘iá»ƒm Ä‘Ã­ch cho váº­n chuyá»ƒn báº£o thuáº¿", &today, n).is_ok()
                    {
                        // Verify khÃ´ng pháº£i description edit (dÃ i quÃ¡ má»©c date)
                        ui_log_info(format!("[Váº­n chuyá»ƒn] Thá»­ set NgÃ y dá»± kiáº¿n Ä‘áº¿n á»Ÿ n={}", n));
                        date_set = true;
                        break;
                    }
                }
                if !date_set {
                    ui_log(LogLevel::Warn,
                        "â­  Skip 'NgÃ y dá»± kiáº¿n Ä‘áº¿n' â€” locate fail, user fill tay".to_string());
                }
            }
        }

        progress("ThÃ´ng tin khÃ¡c", 92.0);
        // Patch 35: Pháº§n ghi chÃº cÃ³ thá»ƒ lÃ  field dÃ i, dÃ¹ng keyboard
        if let Err(e) = self.set_field_masked(form, "Pháº§n ghi chÃº:",
            "Giao hÃ ng tá»« nhÃ  xÆ°á»Ÿng 72 cá»§a cÃ´ng ty Samtec VN", 0)
        {
            ui_log(LogLevel::Warn, format!("â­  Skip 'Pháº§n ghi chÃº:': {}", e));
        }

            self.check_stopped()?;
        } // end nhÃ³m 4 (Váº­n chuyá»ƒn)

        // â”€â”€ NhÃ³m 5: Danh sÃ¡ch hÃ ng (luÃ´n cháº¡y) â”€â”€
        progress("Chuyá»ƒn tab Danh sÃ¡ch hÃ ng", 93.0);
        self.switch_to_tab(form, "Danh sÃ¡ch hÃ ng")?;
        thread::sleep(Duration::from_millis(800));

        progress("Import hÃ ng tá»« Excel", 94.0);
        self.import_hang_from_excel(form, xlsx_path)?;

        self.switch_to_tab(form, "ThÃ´ng tin chung")?;
        thread::sleep(Duration::from_millis(400));

        self.check_stopped()?;

        progress("Click Ghi", 98.0);
        // Patch 37.14: Mouse click Ghi thay vÃ¬ UIA Invoke.
        // UIA Invoke block 60s vÃ¬ Ghi má»Ÿ modal popup (giá»‘ng btn import).
        ui_log_info("[export] Click Ghi trÃªn form chÃ­nh (mouse click)");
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
            // Fallback: Invoke (sáº½ block nhÆ°ng váº«n hoáº¡t Ä‘á»™ng)
            let _ = Locator::invoke(&btn_ghi);
        }
        timing::record_step("click_ghi", "Button.Ghi", StepKind::Action,
            t_ghi_act.elapsed().as_millis(), true, "mouse_click");
        // Patch 37.63.46: sleep 2000â†’400ms (xem comment á»Ÿ process_import L620)
        self.sleep_interruptible(400)?;
        // Patch 37.45: v268 popup "ÄÃ£ ghi xong" cÃ³ nÃºt OK â†’ cáº§n click OK; v264 giá»¯ nguyÃªn.
        let t_popup = std::time::Instant::now();
        let popups = self.handle_post_action_popup(30_000)?;
        timing::record_step("handle_post_action_popup", "Dialog.DaGhi", StepKind::Wait,
            t_popup.elapsed().as_millis(), true,
            &format!("handled={}", popups.len()));

        // Phase #11: In TK + Cáº®T file export vá» folder invoice, TRÆ¯á»šC scroll+STT+TK Má»›i.
        let tokhai_file = self.print_and_collect_tokhai(form, Some(xlsx_path), FlowType::Export);

        // Patch 37.62: Äá»c STT sau Click Ghi thÃ nh cÃ´ng, TRÆ¯á»šC final_action.
        self.scroll_form_to_top(form);
        thread::sleep(Duration::from_millis(300));
        let so_to_khai = self.read_so_to_khai(form);
        if let Some(ref s) = so_to_khai {
            ui_log(LogLevel::Success, format!("[export] STT tá» khai = {}", s));
        }

        // Patch 37.18: Thá»±c thi final action (Ä‘Ã³ng form / TK Má»›i / chuyá»ƒn flow)
        progress("HoÃ n táº¥t â€” thá»±c hiá»‡n hÃ nh Ä‘á»™ng cuá»‘i", 99.0);
        let _ = self.execute_final_action(form, final_action, FlowType::Export);

        Ok(EcusResult {
            popups_handled: popups,
            saved_ok: true,
            so_to_khai,
            tokhai_file,
        })
    }

    /// Phase #11: Sau khi Ghi + OK popup, TRÆ¯á»šC khi báº¥m "TK Má»›i":
    ///   1. Click "In TK" â†’ ECUS export file Excel vÃ o Tempts + auto-má»Ÿ báº±ng
    ///      app liÃªn káº¿t (.xls/.xlsx â†’ LibreOffice/WPS/Excel).
    ///   2. Chá» 10s cho cá»­a sá»• Excel má»Ÿ lÃªn.
    ///   3. ÄÃ³ng cá»­a sá»• Excel/WPS/LibreOffice (WM_CLOSE qua HWND title "ToKhaiHQ7").
    ///   4. TÃ¬m file ToKhaiHQ7N_.xls(x) (NK) / ToKhaiHQ7X_.xls(x) (XK) trong Tempts.
    ///   5. Cáº®T (move) file vá» folder invoice (= parent cá»§a xlsx_path). Báº®T BUá»˜C move
    ///      (khÃ´ng copy) vÃ¬ tÃªn file KHÃ”NG Ä‘á»•i â†’ TK káº¿ sáº½ ghi Ä‘Ã¨ lÃªn file cÅ©.
    /// Tráº£ vá» path Ä‘Ã­ch náº¿u OK, None náº¿u báº¥t ká»³ bÆ°á»›c nÃ o fail. Má»i fail Ä‘á»u NON-FATAL:
    /// log warn + return None, KHÃ”NG cháº·n luá»“ng TK Má»›i.
    fn print_and_collect_tokhai(
        &self,
        form: &Locator,
        xlsx_path: Option<&Path>,
        flow: FlowType,
    ) -> Option<String> {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        use std::path::PathBuf;

        // Phase #12: Folder export tá» khai cá»§a ECUS5 â€” per-mÃ¡y, user cáº¥u hÃ¬nh á»Ÿ WORKER
        // (nÃºt "Cáº¥u hÃ¬nh file Tá» khai"). Fallback DEFAULT náº¿u chÆ°a Ä‘áº·t.
        let export_dir_str = crate::config::tokhai_export_dir();
        let export_dir = Path::new(&export_dir_str);
        // Prefix + ÄUÃ”I file cáº§n láº¥y theo flow:
        //  - NHáº¬P (IDA): In TK ra 2 file ToKhaiHQ7N_ â†’ láº¥y .xlsx (báº£n xÃ¡c nháº­n ná»™i dung),
        //    bá» .xls (97-2003 = káº¿t quáº£ phÃ¢n luá»“ng).
        //  - XUáº¤T (EDA): In TK ra DUY NHáº¤T 1 file ToKhaiHQ7X_.xls (97-2003 = báº£n xÃ¡c nháº­n
        //    ná»™i dung tá» khai xuáº¥t) â†’ láº¥y chÃ­nh .xls Ä‘Ã³.
        let (prefix, want_ext) = match flow {
            FlowType::Import => ("ToKhaiHQ7N_", ".xlsx"),
            FlowType::Export => ("ToKhaiHQ7X_", ".xls"),
        };

        // dest folder = folder cá»§a invoice (parent cá»§a HANG NHAP/XUAT.xlsx).
        let dest_dir: PathBuf = match xlsx_path.and_then(|p| p.parent()) {
            Some(d) => d.to_path_buf(),
            None => {
                ui_log(LogLevel::Warn,
                    "[InTK] KhÃ´ng xÃ¡c Ä‘á»‹nh Ä‘Æ°á»£c folder invoice (xlsx_path=None) â†’ bá» qua In TK");
                return None;
            }
        };

        // â”€â”€ 1. Click "In TK" â”€â”€
        ui_log_info("[InTK] Click nÃºt 'In TK'");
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
                ui_log(LogLevel::Warn, "[InTK] KhÃ´ng tÃ¬m nÃºt 'In TK' báº±ng name â†’ fallback Alt+I");
                send_alt_combo(VK_I).is_ok()
            }
        };
        if !clicked {
            ui_log(LogLevel::Warn, "[InTK] Click 'In TK' fail â†’ bá» qua, váº«n tiáº¿p tá»¥c TK Má»›i");
            return None;
        }

        // ECUS cÃ³ thá»ƒ hiá»‡n popup "Chá»n máº«u in"/xÃ¡c nháº­n trÆ°á»›c khi export â†’ handle OK/Yes.
        let _ = dialog::handle_all_popups(&self.uia, 1_500);

        // â”€â”€ 2. Chá» ~5s cho Excel/LibreOffice má»Ÿ file (quan sÃ¡t thá»±c táº¿ ~4s lÃ  Ä‘Ã£ hiá»‡n).
        ui_log_info("[InTK] Chá» 5s cho cá»­a sá»• Excel/LibreOffice má»Ÿ file export...");
        let _ = self.sleep_interruptible(5_000);

        // â”€â”€ 3. ÄÃ³ng Táº¤T Cáº¢ cá»­a sá»• Excel/WPS/LibreOffice (title chá»©a "ToKhaiHQ7") â”€â”€
        // In TK ra 2 file (.xls phÃ¢n luá»“ng + .xlsx báº£n xÃ¡c nháº­n) â†’ cÃ³ thá»ƒ má»Ÿ 2 cá»­a sá»•.
        // PHáº¢I Ä‘Ã³ng háº¿t trÆ°á»›c khi copy/xÃ³a (viewer giá»¯ lock file).
        let mut closed = 0;
        for _ in 0..6 {
            match find_window_title_contains("ToKhaiHQ7") {
                Some(hwnd) => {
                    ui_log_info(format!("[InTK] ÄÃ³ng cá»­a sá»• Excel (hwnd={:#x})", hwnd));
                    close_window_by_hwnd(hwnd);
                    closed += 1;
                    thread::sleep(Duration::from_millis(1200));
                }
                None => break,
            }
        }
        if closed == 0 {
            ui_log(LogLevel::Warn,
                "[InTK] KhÃ´ng tÃ¬m cá»­a sá»• Excel 'ToKhaiHQ7' (cÃ³ thá»ƒ chÆ°a má»Ÿ hoáº·c Ä‘Ã£ Ä‘Ã³ng)");
        }
        // Chá» thÃªm 1s cho OS nháº£ file lock sau khi viewer Ä‘Ã³ng.
        thread::sleep(Duration::from_millis(1000));

        // â”€â”€ 4. TÃ¬m file Ä‘Ãºng Ä‘uÃ´i theo flow (NHáº¬P: .xlsx / XUáº¤T: .xls).
        let src = match find_tokhai_file(export_dir, prefix, want_ext) {
            Some(p) => p,
            None => {
                ui_log(LogLevel::Warn, format!(
                    "[InTK] KhÃ´ng tÃ¬m tháº¥y file '{}*{}' trong {}", prefix, want_ext, export_dir_str));
                // Váº«n dá»n temp phÃ²ng cÃ²n file rÃ¡c.
                let _ = delete_tokhai_temp_files(export_dir, prefix);
                return None;
            }
        };
        let file_name = src.file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("{}.xlsx", prefix));

        // â”€â”€ 5. COPY .xlsx vá» folder invoice, rá»“i XÃ“A Cáº¢ 2 file (.xls + .xlsx) trong temp.
        // XÃ³a cáº£ 2 vÃ¬ má»—i láº§n In TK Ä‘á»u ra file TÃŠN GIá»NG NHAU â†’ trÃ¡nh nháº§m láº§n sau.
        let dest = dest_dir.join(&file_name);
        let result = match std::fs::copy(&src, &dest) {
            Ok(_) => {
                ui_log(LogLevel::Success, format!(
                    "[InTK] ÄÃ£ lÆ°u file tá» khai (.xlsx) â†’ {}", dest.display()));
                Some(dest.to_string_lossy().to_string())
            }
            Err(e) => {
                ui_log(LogLevel::Warn, format!(
                    "[InTK] Copy file tá» khai fail: {} â†’ bá» qua", e));
                None
            }
        };
        // Dá»n temp: xÃ³a má»i file prefix* (.xls + .xlsx) trong export_dir.
        let n_del = delete_tokhai_temp_files(export_dir, prefix);
        ui_log_info(format!("[InTK] ÄÃ£ xÃ³a {} file '{}*' trong temp", n_del, prefix));
        result
    }

    /// Patch 37.18: Thá»±c thi hÃ nh Ä‘á»™ng cuá»‘i cÃ¹ng sau khi táº¡o tá» khai xong.
    ///   - CloseForm       â†’ click nÃºt "ÄÃ³ng" á»Ÿ main form â†’ vá» list tá» khai / mÃ n hÃ¬nh chÃ­nh
    ///   - NewDeclaration  â†’ click nÃºt "TK Má»›i" â†’ chá» 3s â†’ verify MÃ£ loáº¡i hÃ¬nh trá»‘ng
    ///   - SwitchFlow(new) â†’ Ä‘Ã³ng form hiá»‡n táº¡i + má»Ÿ form flow má»›i (menu Tá» khai háº£i quan â†’ ÄÄƒng kÃ½ má»›i...)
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
                ui_log_info("[final] CloseForm â€” click 'ÄÃ³ng' trÃªn form chÃ­nh");
                if let Ok(btn) = form.find_button_by_name("ÄÃ³ng") {
                    if let Ok(r) = btn.get_bounding_rectangle() {
                        let cx = (r.get_left() + r.get_right()) / 2;
                        let cy = (r.get_top() + r.get_bottom()) / 2;
                        mouse_click_abs(cx, cy);
                        thread::sleep(Duration::from_millis(500));
                        // Handle popup confirm "Báº¡n cÃ³ muá»‘n Ä‘Ã³ng?" náº¿u cÃ³
                        let _ = dialog::handle_all_popups(&self.uia, 2_000)?;
                        ui_log_info("[final] ÄÃ£ click ÄÃ³ng");
                        return Ok(());
                    }
                }
                // Fallback: Alt+C (shortcut menu Close)
                ui_log(LogLevel::Warn, "[final] KhÃ´ng tÃ¬m ÄÃ³ng â†’ Alt+C fallback");
                let _ = send_alt_combo(VK_C);
                thread::sleep(Duration::from_millis(500));
                Ok(())
            }
            FinalAction::NewDeclaration => {
                ui_log_info("[final] NewDeclaration â€” click 'TK Má»›i' + chá» 3s");
                let btn_tk_moi = form.find_button_by_name("TK Má»›i")?;
                if let Ok(r) = btn_tk_moi.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    mouse_click_abs(cx, cy);
                } else {
                    let _ = Locator::invoke(&btn_tk_moi);
                }
                // Confirm dialog "Báº¡n cÃ³ muá»‘n táº¡o má»›i tá» khai?" náº¿u cÃ³
                thread::sleep(Duration::from_millis(300)); // Patch 37.63.46: 500â†’300ms
                let _ = dialog::handle_all_popups(&self.uia, 2_000)?;
                // Patch 37.63.46: Thay sleep(3000) cá»©ng báº±ng poll MÃ£ loáº¡i hÃ¬nh emptied.
                // Form reset thÆ°á»ng xong trong 500-1500ms; sleep 3s LUÃ”N dÆ° ~1.5-2s/invoice.
                // Patch 37.63.48 (Phase #4): Bá»Ž invalidate_snapshot() á»Ÿ Ä‘Ã¢y â€” TK Má»›i chá»‰
                // reset VALUE cá»§a cÃ¡c edit, khÃ´ng thay Ä‘á»•i element references hoáº·c rect
                // positions. Snapshot váº«n hoÃ n toÃ n valid; keep â†’ trÃ¡nh rebuild 3-4s per
                // invoice (big win cho invoice 2-5 trong JOB).
                let deadline = std::time::Instant::now() + Duration::from_millis(3500);
                let mut reset_ok = false;
                while std::time::Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(150));
                    if self.check_stopped().is_err() { break; }
                    if let Ok(el) = form.find_edit_after_label("MÃ£ loáº¡i hÃ¬nh:", 0) {
                        let v = Locator::get_value(&el).unwrap_or_default();
                        if v.trim().is_empty() {
                            reset_ok = true;
                            ui_log_info(format!(
                                "[final] TK Má»›i form reset xong sau {}ms (poll)",
                                3500 - (deadline.saturating_duration_since(std::time::Instant::now())).as_millis()));
                            break;
                        }
                    }
                }
                if !reset_ok {
                    ui_log(LogLevel::Warn,
                        "[final] TK Má»›i: poll reset timeout 3.5s â€” form cÃ³ thá»ƒ chÆ°a reset, váº«n tiáº¿p tá»¥c");
                }
                // Patch 37.19: Form sau TK Má»›i VáºªN Ä‘ang scroll á»Ÿ Ä‘Ã¡y â†’ PHáº¢I cuá»™n
                // ngÆ°á»£c lÃªn Ä‘á»‰nh, náº¿u khÃ´ng "MÃ£ loáº¡i hÃ¬nh" off-screen â†’ crash ECUS5.
                ui_log_info("[final] TK Má»›i â€” scroll form vá» Ä‘á»‰nh trÆ°á»›c khi fill invoice káº¿");
                self.scroll_form_to_top(form);
                Ok(())
            }
            FinalAction::SwitchFlow(new_flow) => {
                ui_log_info(format!(
                    "[final] SwitchFlow: Ä‘Ã³ng form {:?} â†’ má»Ÿ form {:?}", current_flow, new_flow));
                // 1. ÄÃ³ng form hiá»‡n táº¡i
                if let Ok(btn) = form.find_button_by_name("ÄÃ³ng") {
                    if let Ok(r) = btn.get_bounding_rectangle() {
                        let cx = (r.get_left() + r.get_right()) / 2;
                        let cy = (r.get_top() + r.get_bottom()) / 2;
                        mouse_click_abs(cx, cy);
                        thread::sleep(Duration::from_millis(800));
                        let _ = dialog::handle_all_popups(&self.uia, 2_000)?;
                    }
                }
                // 2. Má»Ÿ form flow má»›i qua menu "Tá» khai háº£i quan"
                thread::sleep(Duration::from_millis(500));
                let menu_item = match new_flow {
                    FlowType::Export => "ÄÄƒng kÃ½ má»›i tá» khai xuáº¥t kháº©u (EDA)",
                    FlowType::Import => "ÄÄƒng kÃ½ má»›i tá» khai nháº­p kháº©u (IDA)",
                };
                // Alt+T má»Ÿ menu "Tá» khai háº£i quan" (náº¿u AccessKey khá»›p), sau Ä‘Ã³ tÃ¬m menu item
                // Thay vÃ¬ AccessKey (cÃ³ thá»ƒ khÃ¡c), dÃ¹ng UIA walk menu bar
                if let Err(e) = self.click_menu_item("Tá» khai háº£i quan", menu_item) {
                    ui_log(LogLevel::Warn, format!(
                        "[final] KhÃ´ng má»Ÿ Ä‘Æ°á»£c menu â†’ {}: {}", menu_item, e));
                    return Err(anyhow!("SwitchFlow: {}", e));
                }
                // Chá» form má»›i má»Ÿ + maximize
                thread::sleep(Duration::from_millis(1500));
                ui_log_info("[final] ÄÃ£ má»Ÿ form má»›i â€” invoice káº¿ tiáº¿p sáº½ tá»± fill");
                Ok(())
            }
        }
    }

    /// Patch 37.18: Click menu item con qua menu bar (vd. Tá» khai háº£i quan â†’ ÄÄƒng kÃ½ má»›i...)
    fn click_menu_item(&self, menu_name: &str, item_name: &str) -> Result<()> {
        use crate::models::ui_log_info;
        use uiautomation::controls::ControlType;
        use uiautomation::types::{TreeScope, UIProperty};
        use uiautomation::variants::Variant;

        // TÃ¬m ECUS5 main window
        let ecus_hwnd = find_ecus5_main_hwnd()
            .ok_or_else(|| anyhow!("KhÃ´ng tÃ¬m tháº¥y cá»­a sá»• ECUS5"))?;
        bring_hwnd_foreground(ecus_hwnd);
        thread::sleep(Duration::from_millis(200));

        let root = self.uia.get_root_element()?;

        // Find menu bar â†’ menu "Tá» khai háº£i quan"
        let cond_menu = self.uia.create_property_condition(
            UIProperty::Name,
            Variant::from(menu_name),
            None,
        )?;
        let menu = root.find_first(TreeScope::Descendants, &cond_menu)
            .map_err(|e| anyhow!("KhÃ´ng tÃ¬m menu '{}': {}", menu_name, e))?;

        ui_log_info(format!("[menu] Click '{}' Ä‘á»ƒ má»Ÿ dropdown", menu_name));
        if let Ok(r) = menu.get_bounding_rectangle() {
            let cx = (r.get_left() + r.get_right()) / 2;
            let cy = (r.get_top() + r.get_bottom()) / 2;
            mouse_click_abs(cx, cy);
        } else {
            let _ = Locator::invoke(&menu);
        }
        thread::sleep(Duration::from_millis(500));

        // Find menu item "ÄÄƒng kÃ½ má»›i..."
        let cond_item = self.uia.create_property_condition(
            UIProperty::Name,
            Variant::from(item_name),
            None,
        )?;
        let item = root.find_first(TreeScope::Descendants, &cond_item)
            .map_err(|e| anyhow!("KhÃ´ng tÃ¬m menu item '{}': {}", item_name, e))?;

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
        ui_log_info("[scroll_form_to_bottom] Focus form + Ctrl+End + Page Down Ã— 5");
        let _ = form.focus_main();
        // (body below â€” timing recorded at end)
        self.scroll_form_to_bottom_impl(form);
        timing::record_step("scroll_form_to_bottom", "Form", StepKind::Action,
            __t.elapsed().as_millis(), true, "Ctrl+End + PgDnÃ—5");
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
        // Patch 37.28: giá»¯ snapshot (khá»›p tÆ°Æ¡ng Ä‘á»‘i báº¥t biáº¿n vá»›i scroll) â€” xem scroll_form_to_top.
    }

    /// Patch 37.19: Scroll container form NGÆ¯á»¢C lÃªn Ä‘áº§u.
    ///
    /// Sau khi táº¡o xong 1 tá» khai, form Ä‘ang bá»‹ scroll xuá»‘ng Ä‘Ã¡y (do
    /// `scroll_form_to_bottom` á»Ÿ bÆ°á»›c Váº­n chuyá»ƒn/Ghi). Khi báº¥m "TK Má»›i" Ä‘á»ƒ
    /// reset form cho invoice káº¿ tiáº¿p, ECUS5 GIá»® NGUYÃŠN vá»‹ trÃ­ scroll á»Ÿ Ä‘Ã¡y.
    /// LÃºc Ä‘Ã³ field "MÃ£ loáº¡i hÃ¬nh:" náº±m ngoÃ i vÃ¹ng nhÃ¬n tháº¥y â†’ `set_field`
    /// gá»i `set_focus()` trÃªn control off-screen (Ä‘Ã£ bá»‹ dispose khi reset)
    /// â†’ ECUS5 crash ("Cannot access a disposed object: 'LinkLabel'").
    ///
    /// Giáº£i phÃ¡p: focus form â†’ Ctrl+Home â†’ Page Up Ã— 10 Ä‘á»ƒ cháº¯c cháº¯n vá» Ä‘á»‰nh,
    /// rá»“i set_focus lÃªn chÃ­nh edit "MÃ£ loáº¡i hÃ¬nh:" Ä‘á»ƒ WinForms cuá»™n nÃ³ vÃ o
    /// vÃ¹ng nhÃ¬n tháº¥y (scroll-into-view) trÆ°á»›c khi invoice káº¿ tiáº¿p fill.
    /// Patch 37.22: Scroll form vá» Ä‘á»‰nh báº±ng cÃ¡ch KÃ‰O thanh trÆ°á»£t (thumb) lÃªn trÃªn.
    ///
    /// Keyboard (Ctrl+Home / Page Up) KHÃ”NG Äƒn trÃªn form nÃ y, vÃ  set_focus vÃ o field
    /// gÃ¢y báº¥m nháº§m. Giáº£i phÃ¡p má»›i: thao tÃ¡c trá»±c tiáº¿p lÃªn scrollbar dá»c giá»‘ng ngÆ°á»i
    /// dÃ¹ng â€” tÃ¬m thumb 'Position' â†’ nháº¥n giá»¯ chuá»™t trÃªn thumb â†’ kÃ©o tháº³ng má»™t máº¡ch
    /// lÃªn quÃ¡ Ä‘á»‰nh track â†’ tháº£. Windows tá»± clamp thumb vá» vá»‹ trÃ­ min (Ä‘á»‰nh). Chá»‰ 1
    /// thao tÃ¡c kÃ©o nÃªn nhanh hÆ¡n click Page-up nhiá»u láº§n.
    ///
    /// Fallback (khÃ´ng tÃ¬m tháº¥y scrollbar/thumb): keyboard Ctrl+Home + Page Up.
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

        // Patch 37.63.48 (Phase #4): Cache scrollbar per-HWND qua THREAD-LOCAL (sá»‘ng
        // qua táº¥t cáº£ invoice trong JOB) thay vÃ¬ per-Locator (chá»‰ 1 invoice).
        // Láº§n Ä‘áº§u toÃ n JOB: tÃ¬m + cache ~3-4s.
        // Má»i láº§n sau (cÃ¹ng HWND): hit cache ~400ms (chá»‰ 2 get_rect + drag).

        let hwnd = form.native_hwnd().unwrap_or(0);
        let cached = get_cached_scroll(hwnd);

        let (sb_el, thumb) = if let Some((s, t)) = cached {
            ui_log_info("[scroll_form_to_top] âœ“ L2 cache HIT (HWND thread-local)");
            (s, t)
        } else {
            // Láº§n Ä‘áº§u toÃ n thread: find scrollbar (~3-4s)
            ui_log_info("[scroll_form_to_top] Cache miss â†’ UIA find scrollbar láº§n Ä‘áº§u");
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
                        "[scroll_form_to_top] KhÃ´ng tháº¥y scrollbar dá»c â†’ fallback keyboard");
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
                        "[scroll_form_to_top] KhÃ´ng tháº¥y thumb â†’ fallback keyboard");
                    self.scroll_top_keyboard(form);
                    return;
                }
            };

            // LÆ°u vÃ o L2 cache (thread-local, HWND-keyed)
            set_cached_scroll(hwnd, (sb.clone(), t.clone()));
            ui_log_info(format!(
                "[scroll_form_to_top] âœ“ ÄÃ£ cache scrollbar + thumb vÃ o L2 (hwnd={:#x}) â€” invoice sau sáº½ hit", hwnd));
            (sb, t)
        };

        // Láº¥y rect tÆ°Æ¡i (thumb Ä‘Ã£ di chuyá»ƒn sau scroll trÆ°á»›c Ä‘Ã³)
        let sb_top = match sb_el.get_bounding_rectangle() {
            Ok(r) => r.get_top(),
            Err(_) => {
                clear_cached_scroll(hwnd);
                ui_log(LogLevel::Warn,
                    "[scroll_form_to_top] Scrollbar L2 stale â†’ clear cache + fallback keyboard");
                self.scroll_top_keyboard(form);
                return;
            }
        };
        let tr = match get_rect(&thumb) {
            Ok(r) => r,
            Err(_) => {
                clear_cached_scroll(hwnd);
                ui_log(LogLevel::Warn,
                    "[scroll_form_to_top] Thumb L2 stale â†’ clear cache + fallback keyboard");
                self.scroll_top_keyboard(form);
                return;
            }
        };

        let cx = tr.x + tr.w / 2;
        let cy = tr.center_y();
        let target_y = sb_top - 40; // overshoot 40px Ä‘á»ƒ clamp vá» min
        ui_log_info(format!(
            "[scroll_form_to_top] KÃ©o thumb ({},{}) â†’ y={}", cx, cy, target_y));
        mouse_drag_abs(cx, cy, cx, target_y);
        // Patch 37.63.47: 300â†’150ms. Drag xong form Ä‘Ã£ scroll ngay; 150ms Ä‘á»§ Ä‘á»ƒ
        // VB6 commit WM_VSCROLL event.
        thread::sleep(Duration::from_millis(150));
        // Patch 37.28: giá»¯ snapshot (khá»›p tÆ°Æ¡ng Ä‘á»‘i báº¥t biáº¿n vá»›i scroll).
        ui_log_info("[scroll_form_to_top] Done â€” Ä‘Ã£ kÃ©o thumb lÃªn Ä‘á»‰nh");
    }

    /// Patch 37.22: Fallback scroll lÃªn Ä‘á»‰nh báº±ng keyboard (khi khÃ´ng thao tÃ¡c Ä‘Æ°á»£c
    /// scrollbar). KHÃ”NG cÃ²n set_focus vÃ o field Ä‘á»ƒ trÃ¡nh báº¥m nháº§m.
    fn scroll_top_keyboard(&self, form: &Locator) {
        use crate::models::ui_log_info;
        // Patch 37.63.46: RÃºt gá»n. TrÆ°á»›c: focus(100) + Ctrl+Home(150) + PgUpÃ—10(600) +
        // settle(200) = 1050ms. Giá»: focus(50) + Ctrl+Home(200) + PgUpÃ—3(180) + settle(100)
        // = 530ms. Ctrl+Home Ä‘Ã£ scroll vá» Ä‘á»‰nh, PgUpÃ—10 dÆ° thá»«a nhÆ°ng giá»¯ Ã—3 phÃ²ng VB6 form
        // cÃ³ nested pane khÃ´ng báº¯t Ctrl+Home.
        ui_log_info("[scroll_top_keyboard] Ctrl+Home + PgUp Ã— 3 (fast)");
        let _ = form.focus_main();
        thread::sleep(Duration::from_millis(50));
        let _ = send_ctrl_home();
        thread::sleep(Duration::from_millis(200));
        for _ in 0..3 {
            let _ = send_key(VK_PRIOR);
            thread::sleep(Duration::from_millis(40));
        }
        thread::sleep(Duration::from_millis(100));
        // Patch 37.28: giá»¯ snapshot (khá»›p tÆ°Æ¡ng Ä‘á»‘i báº¥t biáº¿n vá»›i scroll).
    }

    /// Patch 37.47: Focus grid tab Danh sÃ¡ch hÃ ng â€” Báº®T BUá»˜C trÆ°á»›c khi F6.
    /// VB6 F6 shortcut chá»‰ trigger khi focus Ä‘ang á»Ÿ grid level.
    ///
    /// User confirm (áº£nh Accessibility Insights báº£n 264 + 268):
    ///   - Click vÃ o ROW (vd Row0) â†’ VB6 enter cell edit mode â†’ F6 khÃ´ng trigger
    ///   - DOUBLE-CLICK vÃ o vÃ¹ng trá»‘ng â†’ má»Ÿ form "HÃ ng tá» khai xuáº¥t" (nháº­p 1 item thá»§ cÃ´ng) â†’ sai
    ///   - **SINGLE CLICK vÃ o vÃ¹ng trá»‘ng dÆ°á»›i Row0** (trong `pane 'C1TrueDBGrid1'`) â†’ Ä‘Ãºng
    ///     â†’ focus á»Ÿ grid-level â†’ F6 má»Ÿ dialog Excel
    ///
    /// Strategy: tÃ¬m pane 'C1TrueDBGrid1' â†’ SINGLE click sÃ¡t Ä‘Ã¡y grid (empty area).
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

        // Patch 37.47.2: Target C1TrueDBGrid1 + SINGLE click vÃ¹ng empty Ä‘Ã¡y grid
        if let Ok(grid) = form.find_by_name_exact("C1TrueDBGrid1") {
            if let Ok(rect) = grid.get_bounding_rectangle() {
                let cx = (rect.get_left() + rect.get_right()) / 2;
                let cy = rect.get_bottom() - 20;
                ui_log_info(format!(
                    "[focus_grid] Single-click ({},{}) â€” vÃ¹ng trá»‘ng Ä‘Ã¡y C1TrueDBGrid1",
                    cx, cy));
                mouse_click_abs(cx, cy);
                thread::sleep(Duration::from_millis(400)); // settle focus
                return Ok(());
            }
        }

        // Fallback 1: dÃ¹ng header "TÃªn hÃ ng" + offset Lá»šN xuá»‘ng (xa khá»i Row0)
        if let Ok(header) = form.find_by_name_exact("TÃªn hÃ ng (mÃ´ táº£ chi tiáº¿t)") {
            if let Ok(rect) = header.get_bounding_rectangle() {
                let cx = (rect.get_left() + rect.get_right()) / 2;
                let cy = rect.get_bottom() + 500;
                ui_log_info(format!(
                    "[focus_grid] Fallback single-click ({},{}) â€” dÆ°á»›i header 'TÃªn hÃ ng' 500px", cx, cy));
                mouse_click_abs(cx, cy);
                thread::sleep(Duration::from_millis(400));
                return Ok(());
            }
        }

        // Fallback 2: "ThÃªm má»›i" + offset lá»›n
        if let Ok(btn) = form.find_button_by_name("ThÃªm má»›i") {
            if let Ok(rect) = btn.get_bounding_rectangle() {
                let cx = (rect.get_left() + rect.get_right()) / 2;
                let cy = rect.get_bottom() + 500;
                ui_log_info(format!(
                    "[focus_grid] Fallback single-click ({},{}) â€” dÆ°á»›i 'ThÃªm má»›i' 500px", cx, cy));
                mouse_click_abs(cx, cy);
                thread::sleep(Duration::from_millis(400));
                return Ok(());
            }
        }

        // Fallback 3: giá»¯a mÃ n hÃ¬nh (last resort)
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

    /// Patch 37.47.2: Náº¿u form "HÃ ng tá» khai xuáº¥t/nháº­p" lá»¡ bá»‹ má»Ÿ (double-click trÃºng),
    /// dismiss nÃ³ Ä‘á»ƒ khÃ´ng cháº·n F6. Gá»i trÆ°á»›c F6 cho an toÃ n.
    fn dismiss_item_detail_form_if_open(&self) {
        use crate::models::{ui_log, LogLevel};
        for title in ["HÃ ng tá» khai xuáº¥t", "HÃ ng tá» khai nháº­p"] {
            if let Ok(dlg) = Locator::attach(title) {
                ui_log(LogLevel::Warn, format!(
                    "[focus_grid] PhÃ¡t hiá»‡n form '{}' Ä‘ang má»Ÿ nháº§m â†’ click ÄÃ³ng", title));
                if let Ok(btn) = dlg.find_button_by_name("ÄÃ³ng") {
                    if let Ok(r) = btn.get_bounding_rectangle() {
                        let cx = (r.get_left() + r.get_right()) / 2;
                        let cy = (r.get_top() + r.get_bottom()) / 2;
                        mouse_click_abs(cx, cy);
                        thread::sleep(Duration::from_millis(400));
                        // Handle popup confirm náº¿u cÃ³
                        let _ = dialog::handle_all_popups(&self.uia, 2_000);
                    }
                }
            }
        }
    }

    /// Patch 37.57 â€” Legacy focus grid cho V264.
    /// Phá»¥c há»“i hÃ nh vi focus_danh_sach_hang_grid cá»§a báº£n code Ä‘Æ¡n version (Ä‘Ã£ work cho v264).
    /// KHÃ”NG Ä‘á»¥ng focus_danh_sach_hang_grid chÃ­nh vÃ¬ v268 Ä‘ang xÃ i phiÃªn báº£n má»›i (C1TrueDBGrid1 + single-click Ä‘Ã¡y).
    fn focus_danh_sach_hang_grid_v264_legacy(&self, form: &Locator) -> Result<()> {
        use crate::models::ui_log_info;
        if let Ok(header) = form.find_by_name_exact("TÃªn hÃ ng (mÃ´ táº£ chi tiáº¿t)") {
            if let Ok(rect) = header.get_bounding_rectangle() {
                let cx = (rect.get_left() + rect.get_right()) / 2;
                let cy = rect.get_bottom() + 40;
                ui_log_info(format!("[focus_grid/v264] Click ({},{}) â€” dÆ°á»›i header 'TÃªn hÃ ng'", cx, cy));
                mouse_click_abs(cx, cy);
                thread::sleep(Duration::from_millis(200));
                return Ok(());
            }
        }
        if let Ok(btn) = form.find_button_by_name("ThÃªm má»›i") {
            if let Ok(rect) = btn.get_bounding_rectangle() {
                let cx = (rect.get_left() + rect.get_right()) / 2;
                let cy = rect.get_bottom() + 120;
                ui_log_info(format!("[focus_grid/v264] Click ({},{}) â€” dÆ°á»›i nÃºt 'ThÃªm má»›i'", cx, cy));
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

    /// Patch 37.62: Äá»c STT tá» khai (sá»‘ thá»© tá»± ECUS cáº¥p) sau Click Ghi thÃ nh cÃ´ng.
    ///
    /// Theo Accessibility Insights: STT field lÃ  1 Edit NO-NAME náº±m cáº¡nh (ngay bÃªn pháº£i)
    /// text label "STT:" á»Ÿ top-right form. Trong UIA tree, edit XUáº¤T HIá»†N TRÆ¯á»šC text
    /// 'STT:' (reverse of normal labelâ†’edit order), nÃªn KHÃ”NG dÃ¹ng find_edit_after_label
    /// Ä‘Æ°á»£c. Strategy: tÃ¬m text node "STT:" â†’ scan all edits cá»§a form â†’ chá»n edit
    /// cÃ¹ng Y center vá»›i label STT: vÃ  x > label.right (ngay bÃªn pháº£i, offset < 100px).
    ///
    /// Tráº£ Some(number string) náº¿u Ä‘á»c Ä‘Æ°á»£c + non-empty + nhÃ¬n nhÆ° sá»‘; None náº¿u khÃ´ng.
    fn read_so_to_khai(&self, form: &Locator) -> Option<String> {
        let __t = std::time::Instant::now();
        let __r = self.read_so_to_khai_impl(form);
        timing::record_step("read_so_to_khai", "Edit.STT", StepKind::Full,
            __t.elapsed().as_millis(), __r.is_some(),
            match &__r { Some(s) => format!("stt={}", s), None => "not_found".to_string() }.as_str());
        __r
    }

    fn read_so_to_khai_impl(&self, form: &Locator) -> Option<String> {
        use crate::models::{ui_log, ui_log_info, LogLevel};

        // TÃ¬m label "STT:" (text node)
        let label_rect = match form.find_by_name_exact("STT:") {
            Ok(el) => get_rect(&el).ok()?,
            Err(_) => {
                // Fallback fuzzy
                match form.find_label_contains("STT:") {
                    Ok(el) => get_rect(&el).ok()?,
                    Err(e) => {
                        ui_log(LogLevel::Warn, format!(
                            "[read_so_to_khai] KhÃ´ng tÃ¬m label STT: ({})", e));
                        return None;
                    }
                }
            }
        };

        let label_cy = label_rect.center_y();
        let label_right = label_rect.x + label_rect.w;

        // Patch 37.63.46: DÃ¹ng edits_with_rects (snapshot cache) thay vÃ¬ all_edits +
        // get_rect per element. TrÆ°á»›c Ä‘Ã¢y 100+ edit Ã— 50ms UIA call = ~5s wasted.
        // Giá» snapshot Ä‘Ã£ cache rect, filter in-memory ~0ms. Save ~4s per EXPORT invoice.
        // ThÃªm EARLY EXIT: tÃ¬m Ä‘Æ°á»£c edit sÃ¡t label (x_dist < 50 + y_diff < 5) â†’ return
        // ngay, khÃ´ng scan tiáº¿p â€” STT edit luÃ´n náº±m sÃ¡t pháº£i label trong ECUS layout.
        let edits = form.edits_with_rects().ok()?;
        let mut best: Option<(uiautomation::UIElement, i32, i32)> = None;
        for (r, e) in edits {
            let y_diff = (r.center_y() - label_cy).abs();
            if y_diff > 15 { continue; }
            let x_dist = r.x - label_right;
            if x_dist < -5 || x_dist > 300 { continue; }
            if r.w < 30 || r.w > 250 { continue; }
            // Early exit: edit sÃ¡t label â†’ cháº¯c cháº¯n lÃ  STT, khÃ´ng cáº§n scan tiáº¿p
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
                "[read_so_to_khai] Edit cáº¡nh STT: rá»—ng (x_dist={} y_diff={})", x_dist, y_diff));
            return None;
        }
        // Verify chá»©a chá»¯ sá»‘ (STT format: "1089" hoáº·c "1,089" hoáº·c dáº¡ng khÃ¡c)
        let has_digit = val_trim.chars().any(|c| c.is_ascii_digit());
        if !has_digit {
            ui_log(LogLevel::Warn, format!(
                "[read_so_to_khai] GiÃ¡ trá»‹ '{}' khÃ´ng chá»©a sá»‘, bá» qua", val_trim));
            return None;
        }
        ui_log_info(format!(
            "[read_so_to_khai] STT = '{}' (x_dist={} y_diff={})", val_trim, x_dist, y_diff));
        Some(val_trim.to_string())
    }

    // â•â•â•â•â•â•â• Helpers â•â•â•â•â•â•â•

    /// Patch 37.17: Set VB6 dropdown field báº±ng geometry click + keyboard.
    /// VB6 dropdown pane = [edit][button "Open"] â€” button náº±m sÃ¡t pháº£i edit.
    /// Invoke/click trÃªn ListItem trong VB6 dropdown KHÃ”NG work (tráº£ OK nhÆ°ng khÃ´ng select).
    /// â†’ LuÃ´n dÃ¹ng KEYBOARD sau khi má»Ÿ dropdown: gÃµ value + Enter.
    fn set_dropdown_field(&self, form: &Locator, label: &str, value: &str) -> Result<()> {
        use crate::models::{ui_log, LogLevel, ui_log_info};
        self.check_stopped()?; // Patch 37.30
        ui_log_info(format!("[dropdown] {} = '{}'", label, value));

        // TÃ¬m edit field gáº§n label
        let el = form.find_edit_after_label(label, 0)
            .or_else(|_| form.find_edit_after_label_contains(label.trim_end_matches(':'), 0))?;

        // â”€â”€ Strategy 1: Focus edit â†’ clear â†’ type value â†’ Tab â”€â”€
        // VB6 dropdown edit cÃ³ thá»ƒ accept keyboard input trá»±c tiáº¿p
        let _ = el.set_focus();
        thread::sleep(Duration::from_millis(150));
        send_ctrl_a()?;
        thread::sleep(Duration::from_millis(50));
        send_key(VK_DELETE)?;
        thread::sleep(Duration::from_millis(50));
        for ch in value.chars() { let _ = send_char(ch); }
        thread::sleep(Duration::from_millis(150));
        // Tab Ä‘á»ƒ commit LostFocus
        send_key(VK_TAB)?;
        thread::sleep(Duration::from_millis(300));

        // Verify: Ä‘á»c láº¡i giÃ¡ trá»‹
        let cur = Locator::get_value(&el).unwrap_or_default();
        if cur.contains(value) {
            ui_log_info(format!("[dropdown] Strategy 1 OK: edit value = '{}'", cur));
            return Ok(());
        }
        ui_log(LogLevel::Warn, format!(
            "[dropdown] Strategy 1 fail: typed '{}' but read '{}'. Try geometry click dropdown", value, cur));

        // â”€â”€ Strategy 2: Geometry click button dropdown â†’ keyboard trong dropdown â”€â”€
        if let Ok(r) = el.get_bounding_rectangle() {
            let btn_x = r.get_right() + 8;
            let btn_y = (r.get_top() + r.get_bottom()) / 2;
            ui_log_info(format!(
                "[dropdown] Geometry click dropdown táº¡i ({},{}) â€” right of edit", btn_x, btn_y));
            mouse_click_abs(btn_x, btn_y);
            thread::sleep(Duration::from_millis(600));

            // Dropdown Ä‘ang má»Ÿ â†’ gÃµ keyboard value â†’ Enter Ä‘á»ƒ chá»n
            ui_log_info(format!("[dropdown] Keyboard type '{}' + Enter trong dropdown", value));
            for ch in value.chars() { let _ = send_char(ch); }
            thread::sleep(Duration::from_millis(200));
            let _ = send_key(VK_RETURN);
            thread::sleep(Duration::from_millis(400));

            // Tab commit
            let _ = send_key(VK_TAB);
            thread::sleep(Duration::from_millis(200));

            // Verify láº§n 2
            let cur2 = Locator::get_value(&el).unwrap_or_default();
            if cur2.contains(value) {
                ui_log_info(format!("[dropdown] Strategy 2 OK: edit value = '{}'", cur2));
            } else {
                ui_log(LogLevel::Warn, format!(
                    "[dropdown] Strategy 2: typed but read '{}'. Field cÃ³ thá»ƒ cáº§n manual fix", cur2));
            }
            return Ok(());
        }

        ui_log(LogLevel::Warn, "[dropdown] No edit rect available");
        Ok(())
    }

    /// Patch 34: ValuePattern-only (Patch 27 style â€” proven work cho háº§u háº¿t field).
    /// Cho field masked numeric dÃ¹ng set_field_masked() thay tháº¿.
    /// Patch 37.46: Verify + retry keyboard náº¿u VB6 "false success" (ValuePattern
    /// tráº£ OK nhÆ°ng field váº«n trá»‘ng) â€” fix case "Tá»•ng trá»‹ giÃ¡ hÃ³a Ä‘Æ¡n" Ä‘Ã´i khi bá»‹ miss.
    fn set_field(&self, form: &Locator, label: &str, value: &str, n: usize) -> Result<()> {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        self.check_stopped()?; // Patch 37.30: dá»«ng ngay trÆ°á»›c má»—i field náº¿u user báº¥m NgÆ°ng
        let t0 = std::time::Instant::now();
        let el = form.find_edit_after_label(label, n)?;
        let find_ms = t0.elapsed().as_millis();
        let t1 = std::time::Instant::now();
        // Patch 37.63.45: Root cause "Ä‘Ã´i lÃºc XK miss 1-2 field" â€” UIA set_focus cÃ³ thá»ƒ
        // tráº£ Ok nhÆ°ng OS focus chÆ°a chuyá»ƒn (VB6 Ä‘ang busy xá»­ lÃ½ KeyPress/validation
        // cá»§a field trÆ°á»›c). Khi ValuePattern.set_value cháº¡y, nÃ³ set vÃ o edit Ä‘Ãºng (vÃ¬
        // dÃ¹ng reference `el`) NHÆ¯NG VB6 LostFocus validation cá»§a field TRÆ¯á»šC fire LÃšC
        // Dá»ŠCH FOCUS â†’ cÃ³ thá»ƒ clear/reject. Náº¿u OS focus chÆ°a ká»‹p chuyá»ƒn sang `el` thÃ¬
        // keystroke fallback cÅ©ng gÃµ nháº§m chá»—.
        //
        // Fix: set_focus + settle dÃ i hÆ¡n (80â†’140ms) Ä‘á»ƒ VB6 ká»‹p xá»­ lÃ½ LostFocus field
        // trÆ°á»›c, Ä‘á»“ng thá»i cháº¡m mouse (focus_edit_by_click) trong retry/fallback path.
        // Trade-off: +60ms Ã— 25 field Ã— 5 invoice = +7.5s/JOB. Cháº¥p nháº­n Ä‘á»ƒ tin cáº­y hÆ¡n.
        el.set_focus()?;
        thread::sleep(Duration::from_millis(140)); // Patch 37.63.45: 80â†’140ms

        // Patch 37.58: Náº¿u ValuePattern fail (read-only, element stale, VB6 lock) â†’
        // KHÃ”NG bubble lá»—i; invalidate snapshot + re-find + keyboard fallback.
        let set_result = Locator::set_value(&el, value);
        if let Err(e) = set_result {
            ui_log(LogLevel::Warn, format!(
                "[field] '{}' ValuePattern fail ({}), fallback keyboard", label, e));
            form.invalidate_snapshot_full(); // Patch 37.63.50: element stale â†’ clear cáº£ shared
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
                    "[field] '{}' keyboard fallback váº«n khÃ´ng set Ä‘Æ°á»£c: read='{}'", label, c_trim));
                return Err(anyhow!("Set field '{}' tháº¥t báº¡i (cáº£ ValuePattern + keyboard)", label));
            }
        } else {
            // Patch 37.63.45: tÄƒng settle 120â†’180ms. VB6 commit value qua ValuePattern
            // KHÃ”NG trigger KeyPress/Change event ngay; cáº§n settle dÃ i hÆ¡n Ä‘á»ƒ event fire
            // vÃ  validation LostFocus (náº¿u cÃ³) ká»‹p cháº¡y. Verify phÃ­a dÆ°á»›i má»›i detect
            // Ä‘Æ°á»£c "false success" khi VB6 Ä‘Ã£ clear field.
            thread::sleep(Duration::from_millis(180));

            // Patch 37.46: Verify. Náº¿u field trá»‘ng hoáº·c khÃ¡c expected â†’ retry báº±ng keyboard.
            // Patch 37.63.45: Náº¾U verify fail, DOUBLE-CHECK vá»›i 1 re-read sau 100ms ná»¯a
            // (phÃ²ng VB6 vá»«a clear giá»¯a 2 láº§n Ä‘á»c). Náº¿u láº§n 2 váº«n fail â†’ retry keyboard.
            let v_trim = value.trim();
            if !v_trim.is_empty() {
                let current = Locator::get_value(&el).unwrap_or_default();
                let c_trim = current.trim();
                let matched = c_trim == v_trim || c_trim.contains(v_trim) || v_trim.contains(c_trim) && !c_trim.is_empty();
                if !matched {
                    // Patch 37.63.45: Re-read sau 100ms Ä‘á»ƒ confirm VB6 Ä‘Ã£ validate xong
                    thread::sleep(Duration::from_millis(100));
                    let current2 = Locator::get_value(&el).unwrap_or_default();
                    let c2_trim = current2.trim();
                    let matched2 = c2_trim == v_trim || c2_trim.contains(v_trim) || v_trim.contains(c2_trim) && !c2_trim.is_empty();
                    if !matched2 {
                        ui_log(LogLevel::Warn, format!(
                            "[field] '{}' VB6 false success: set='{}' read='{}' (confirmed after 100ms) â†’ retry keyboard",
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
                                "[field] '{}' keyboard retry CÅ¨NG fail: read='{}' â€” field cÃ³ thá»ƒ lÃ  dropdown cÃ³ validation",
                                label, c3_trim));
                        }
                    }
                }
            }
        }

        let set_ms = t1.elapsed().as_millis();
        ui_log_info(format!("[field] '{}' = '{}' | tÃ¬m {}ms, nháº­p {}ms", label, value, find_ms, set_ms));
        // Patch 37.63.40: ghi timing log
        timing::record_step("set_field", label, StepKind::Find, find_ms, true, "");
        timing::record_step("set_field", label, StepKind::Action, set_ms, true,
            &format!("value={}", value));
        Ok(())
    }

    /// Patch 34 NEW: Keyboard typing cho VB6 masked numeric field.
    /// Sá»‘ lÆ°á»£ng kiá»‡n / Tá»•ng trá»ng lÆ°á»£ng â€” ValuePattern tráº£ OK giáº£, UI khÃ´ng update.
    /// Pháº£i dÃ¹ng keyboard focus + type.
    fn set_field_masked(&self, form: &Locator, label: &str, value: &str, n: usize) -> Result<()> {
        use crate::models::ui_log_info;
        self.check_stopped()?; // Patch 37.30
        let t0 = std::time::Instant::now();
        let el = form.find_edit_after_label(label, n)?;
        let find_ms = t0.elapsed().as_millis();

        let t1 = std::time::Instant::now();
        self.focus_edit_by_click(&el);

        // Ctrl+A â†’ Delete â†’ type Unicode chars (gÃµ nhÆ° user)
        send_ctrl_a()?;
        thread::sleep(Duration::from_millis(40));
        send_key(VK_DELETE)?;
        thread::sleep(Duration::from_millis(40));
        for ch in value.chars() {
            send_char(ch)?;
        }
        thread::sleep(Duration::from_millis(80));
        let set_ms = t1.elapsed().as_millis();
        ui_log_info(format!("[field/masked] '{}' = '{}' | tÃ¬m {}ms, nháº­p {}ms", label, value, find_ms, set_ms));
        // Patch 37.63.40: ghi timing log
        timing::record_step("set_field_masked", label, StepKind::Find, find_ms, true, "");
        timing::record_step("set_field_masked", label, StepKind::Action, set_ms, true,
            &format!("value={}", value));
        Ok(())
    }

    /// Patch 37.29: Focus 1 edit field CHáº®C CHáº®N trÆ°á»›c khi gÃµ keyboard.
    ///
    /// Sau khi snapshot khiáº¿n field tÃ¬m Ä‘Æ°á»£c 0ms, cÃ¡c field Ä‘iá»n liÃªn tiáº¿p gáº§n nhÆ°
    /// khÃ´ng cÃ²n khoáº£ng nghá»‰ â†’ `set_focus` (UIA) nhiá»u khi CHÆ¯A ká»‹p chuyá»ƒn OS focus
    /// thÃ¬ keyboard Ä‘Ã£ gÃµ, lÃ m dá»¯ liá»‡u lá»t sang field trÆ°á»›c (vd. ngÃ y lá»t vÃ o 'Sá»‘
    /// hÃ³a Ä‘Æ¡n'). Giáº£i phÃ¡p: set_focus + CLICK CHUá»˜T vÃ o giá»¯a field (rect tÆ°Æ¡i) Ä‘á»ƒ
    /// Ã©p OS focus Ä‘Ãºng chá»—, rá»“i má»›i gÃµ.
    fn focus_edit_by_click(&self, el: &uiautomation::UIElement) {
        // Patch 37.40: check stop trÆ°á»›c mouse click (gá»i ráº¥t nhiá»u láº§n trong masked fields)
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

    /// Patch 37.40: Sleep interruptible â€” chia nhá» thÃ nh slices 100ms, tráº£ Err náº¿u user cancel.
    /// DÃ¹ng thay thread::sleep á»Ÿ cÃ¡c wait >= 500ms (f2 popup, Ghi popup, etc.).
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

    /// Patch 37.3: ValuePattern variant vá»›i label fuzzy (contains).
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
        ui_log_info(format!("[field/fuzzy] '{}' = '{}' | tÃ¬m {}ms, nháº­p {}ms", label_partial, value, find_ms, set_ms));
        timing::record_step("set_field_fuzzy", label_partial, StepKind::Find, find_ms, true, "");
        timing::record_step("set_field_fuzzy", label_partial, StepKind::Action, set_ms, true,
            &format!("value={}", value));
        Ok(())
    }

    /// Patch 37.4: Debug helper â€” log tÃªn táº¥t cáº£ element cÃ³ Name chá»©a `partial`
    /// Ä‘á»ƒ diagnose khi UIA lookup fail. DÃ¹ng lowercase so sÃ¡nh cho an toÃ n.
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
                format!("  [dump] KHÃ”NG cÃ³ label nÃ o chá»©a '{}' â†’ VB6 cÃ³ thá»ƒ váº½ label graphical", partial_lower));
        }
    }

    /// Patch 37.10: TÃ¬m label báº±ng UIA (fuzzy), láº¥y bounding rect, mouse click vÃ o
    /// vÃ¹ng bÃªn PHáº¢I label (offset +80px, cÃ¹ng Y center) â€” Ä‘Ã³ lÃ  nÆ¡i Edit náº±m.
    /// Tráº£ true náº¿u click thÃ nh cÃ´ng, false náº¿u khÃ´ng tÃ¬m Ä‘Æ°á»£c label hoáº·c rect.
    fn click_edit_right_of_label(&self, form: &Locator, label_partial: &str) -> bool {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        match form.find_label_contains(label_partial) {
            Ok(label_el) => {
                match label_el.get_bounding_rectangle() {
                    Ok(r) => {
                        // Click vÃ o vÃ¹ng bÃªn pháº£i label: right edge + 40px, center Y
                        let click_x = r.get_right() + 40;
                        let click_y = (r.get_top() + r.get_bottom()) / 2;
                        ui_log_info(format!(
                            "[click_edit_right] label '{}' rect=({},{},{},{}), click táº¡i ({},{})",
                            label_partial, r.get_left(), r.get_top(), r.get_right(), r.get_bottom(),
                            click_x, click_y
                        ));
                        mouse_click_abs(click_x, click_y);
                        true
                    }
                    Err(e) => {
                        ui_log(LogLevel::Warn,
                            format!("[click_edit_right] KhÃ´ng láº¥y Ä‘Æ°á»£c rect label '{}': {}", label_partial, e));
                        false
                    }
                }
            }
            Err(e) => {
                ui_log(LogLevel::Warn,
                    format!("[click_edit_right] KhÃ´ng tÃ¬m tháº¥y label chá»©a '{}': {}", label_partial, e));
                false
            }
        }
    }

    /// Patch 37.3: Keyboard typing variant vá»›i label fuzzy (contains).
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
        ui_log_info(format!("[field/masked-fuzzy] *{}* n={} = '{}' | tÃ¬m {}ms, nháº­p {}ms",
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

    /// Patch 35: Numeric field dÃ¹ng keyboard typing (cho VB6 masked numeric).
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

        // Patch 37.58: ValuePattern fail â†’ keyboard fallback (giá»‘ng set_field).
        let set_result = Locator::set_value(&el, value);
        if let Err(e) = set_result {
            ui_log(LogLevel::Warn, format!(
                "[field/section] [{}] '{}' ValuePattern fail ({}), fallback keyboard",
                section, label, e));
            form.invalidate_snapshot_full(); // Patch 37.63.50: element stale â†’ clear cáº£ shared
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
                return Err(anyhow!("Set field section '{}' / '{}' tháº¥t báº¡i", section, label));
            }
        } else {
            thread::sleep(Duration::from_millis(120)); // Patch 37.46: settle 0â†’120ms

            // Patch 37.46: Verify + retry keyboard
            let v_trim = value.trim();
            if !v_trim.is_empty() {
                let current = Locator::get_value(&el).unwrap_or_default();
                let c_trim = current.trim();
                if c_trim != v_trim && !c_trim.contains(v_trim) {
                    ui_log(LogLevel::Warn, format!(
                        "[field/section] [{}] '{}' false success: set='{}' read='{}' â†’ retry keyboard",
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
        ui_log_info(format!("[field/section] [{}] '{}' = '{}' | tÃ¬m {}ms, nháº­p {}ms",
            section, label, value, find_ms, set_ms));
        let tag = format!("{}/{}", section, label);
        timing::record_step("set_field_in_section", &tag, StepKind::Find, find_ms, true, "");
        timing::record_step("set_field_in_section", &tag, StepKind::Action, set_ms, true,
            &format!("value={}", value));
        Ok(())
    }

    /// Patch 37.43: Set field vá»›i edit náº±m BÃŠN DÆ¯á»šI label (layout table-header).
    /// DÃ¹ng cho IDA "Sá»‘ váº­n Ä‘Æ¡n:" â€” label row + edit trong báº£ng 5 dÃ²ng bÃªn dÆ°á»›i.
    /// Patch 37.46: Verify + retry keyboard náº¿u VB6 false success.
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
                    "[field/below] '{}' false success: set='{}' read='{}' â†’ retry keyboard",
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
        ui_log_info(format!("[field/below] '{}' = '{}' | tÃ¬m {}ms, nháº­p {}ms",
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

        // Patch 37.60: Settle 500ms cho field trÆ°á»›c (MÃ£ loáº¡i hÃ¬nh E11/E42) commit
        // validation hoÃ n táº¥t â€” ECUS auto-fill description + validate xong má»›i unlock
        // field káº¿ tiáº¿p. Náº¿u F2 báº¯n trong lÃºc validation cháº¡y â†’ popup KHÃ”NG má»Ÿ.
        thread::sleep(Duration::from_millis(500));

        let t_find = std::time::Instant::now();
        let el = match form.find_edit_after_label(label, 0) {
            Ok(e) => e,
            Err(e) => {
                ui_log(LogLevel::Error, format!("[set_field_with_f2] KhÃ´ng tÃ¬m tháº¥y field '{}': {}", label, e));
                return Err(e);
            }
        };
        let find_ms = t_find.elapsed().as_millis();

        // Patch 37.60: Retry F2 up to 3 attempts vá»›i timeout + settle tÄƒng dáº§n.
        // Náº¿u popup KHÃ”NG má»Ÿ sau cáº£ 3 â†’ HARD FAIL (user yÃªu cáº§u: "pháº£i F2 trÆ°á»›c rá»“i
        // má»›i nháº­p dá»¯ liá»‡u vÃ o"). KhÃ´ng bypass sang set_value raw vÃ¬ field sáº½ á»Ÿ tráº¡ng
        // thÃ¡i read-only â†’ crash "Cannot call SetValue on read only value".
        let f2_timeouts_ms: [u64; 3] = [8000, 10000, 12000];
        let settle_before_f2_ms: [u64; 3] = [250, 500, 800];
        let settle_after_f2_ms: [u64; 3] = [400, 600, 800];

        let mut popup_opened = false;
        let mut popup_ms_total: u128 = 0;
        for attempt in 0..3 {
            self.check_stopped()?;

            // Má»—i attempt sau attempt 0: invalidate snapshot + re-find element.
            let el_cur = if attempt > 0 {
                form.invalidate_snapshot_full(); // Patch 37.63.50: retry attempt â†’ stale â†’ clear cáº£ shared
                thread::sleep(Duration::from_millis(300));
                form.find_edit_after_label(label, 0).unwrap_or_else(|_| el.clone())
            } else {
                el.clone()
            };

            // CHáº®C CHáº®N focus: click chuá»™t vÃ o center field (khÃ´ng chá»‰ set_focus).
            // set_focus thuáº§n Ä‘Ã´i khi KHÃ”NG chuyá»ƒn OS focus trÃªn VB6 form busy.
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
                        "[set_field_with_f2] attempt {}/3: xá»­ lÃ½ {} popup",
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
                        "[set_field_with_f2] attempt {}/3: KHÃ”NG tháº¥y popup trong {}ms â€” retry vá»›i settle dÃ i hÆ¡n",
                        attempt + 1, f2_timeouts_ms[attempt]));
                }
                Err(e) => {
                    // handle_all_popups fail (vd. user cancel) â†’ khÃ´ng retry, bubble
                    ui_log(LogLevel::Error, format!(
                        "[set_field_with_f2] attempt {}/3: handle_all_popups fail: {}",
                        attempt + 1, e));
                    return Err(anyhow!("handle_all_popups error: {}", e));
                }
            }
        }

        if !popup_opened {
            // Patch 37.60: HARD FAIL khi F2 khÃ´ng má»Ÿ popup. User explicit request:
            // "Ä‘á»ƒ luÃ´n luÃ´n chá», pháº£i F2 trÆ°á»›c rá»“i má»›i nháº­p dá»¯ liá»‡u vÃ o".
            let msg = format!(
                "Field '{}' popup F2 khÃ´ng má»Ÿ sau 3 attempts (tá»•ng {}ms chá»). \
                 NguyÃªn nhÃ¢n cÃ³ thá»ƒ: focus field sai, ECUS treo, hoáº·c validation \
                 field trÆ°á»›c chÆ°a xong. Dá»«ng Ä‘á»ƒ user kiá»ƒm tra thá»§ cÃ´ng.",
                label, popup_ms_total);
            ui_log(LogLevel::Error, format!("[set_field_with_f2] HARD FAIL: {}", msg));
            return Err(anyhow!("{}", msg));
        }

        thread::sleep(Duration::from_millis(300));

        // Re-find element Ä‘á»ƒ cÃ³ fresh reference sau popup.
        let el2 = form.find_edit_after_label(label, 0).unwrap_or_else(|_| el.clone());

        let t_set = std::time::Instant::now();
        let _ = el2.set_focus();
        thread::sleep(Duration::from_millis(80));

        // ValuePattern-first with keyboard fallback (giá»‘ng set_field).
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
                        "[set_field_with_f2] '{}' VB6 false success: set='{}' read='{}' â†’ retry keyboard",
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
                form.invalidate_snapshot_full(); // Patch 37.63.50: element stale â†’ clear cáº£ shared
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
                    Err(anyhow!("Set field '{}' tháº¥t báº¡i (ValuePattern + keyboard Ä‘á»u fail)", label))
                }
            }
        };
        let set_ms = t_set.elapsed().as_millis();
        ui_log_info(format!(
            "[field/f2] '{}' = '{}' | tÃ¬m {}ms, popup {}ms, nháº­p {}ms",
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
        // Patch 37.63.50 (Phase #6): CHá»ˆ clear local snapshot (invalidate_snapshot).
        // KHÃ”NG clear shared cache ná»¯a â€” shared cache keyed per (HWND, tab) sáº½ giá»¯
        // snapshot tab cÅ© dÆ°á»›i key cÅ©, snapshot tab má»›i sáº½ build vÃ  save dÆ°á»›i key má»›i.
        // Quay láº¡i tab cÅ© á»Ÿ invoice sau â†’ HIT cache.
        form.invalidate_snapshot();
        form.set_current_tab(tab_name); // Patch 37.63.50: update tab tag cho L2 cache key
        Ok(())
    }

    /// Patch 37.44: Dispatcher â€” detect version ECUS5 rá»“i gá»i flow tÆ°Æ¡ng á»©ng.
    /// - 6.0.264 (mÃ¡y cÅ©): dialog "Nháº­p danh má»¥c hÃ ng tá»« táº­p tin", nÃºt "Ghi"
    /// - 6.0.268 (mÃ¡y má»›i): dialog "Nháº­p danh sÃ¡ch hÃ ng tá»« file Excel", nÃºt "Thá»±c hiá»‡n"
    /// - KhÃ¡c: throw error Ä‘áº·c biá»‡t "ECUS_VERSION_UNSUPPORTED:X" â†’ app.rs show popup.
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
                ui_log_info("[import_hang] Detect ECUS version 6.0.264 â†’ flow v264");
                self.import_hang_v264(form, xlsx_path)
            }
            EcusVersion::V268 => {
                ui_log_info("[import_hang] Detect ECUS version 6.0.268 â†’ flow v268");
                self.import_hang_v268(form, xlsx_path)
            }
            EcusVersion::Unknown(v) => {
                ui_log(LogLevel::Error, format!(
                    "âš  ECUS5 version '{}' chÆ°a support â€” vui lÃ²ng liÃªn há»‡ IT cáº­p nháº­t tool", v));
                Err(anyhow!("ECUS_VERSION_UNSUPPORTED:{}", v))
            }
        }
    }

    /// Patch 37.44: Parse version tá»« main window title.
    /// Title máº«u: "ECUS5-VNACCS 2018 (Electronic Customs Service) Version: 6.0.268 Lastupdate: 18/12/2026 (Demo Version) - [...]"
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

    /// Patch 37.45 (v268): Chá» popup "ThÃ´ng bÃ¡o" cÃ³ nÃºt OK rá»“i click OK.
    /// DÃ¹ng cho popup "ÄÃ£ nháº­p xong" (sau Thá»±c hiá»‡n import Excel) vÃ 
    /// "ÄÃ£ ghi xong" (sau Ghi form tá» khai). Báº£n 6.0.268 Ä‘á»•i popup tá»« Yes/No
    /// thÃ nh OK-only, handle_all_popups rules cÅ© cÃ³ thá»ƒ miss.
    ///
    /// Patch 37.45.1: UIA name cá»§a window lÃ  ' ThÃ´ng bÃ¡o' (cÃ³ LEADING SPACE)
    /// â†’ exact match fail. Scan all Window descendants, match name.contains("ThÃ´ng bÃ¡o").
    /// Tráº£ true náº¿u Ä‘Ã£ click Ä‘Æ°á»£c OK, false náº¿u timeout.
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
                    // Scan táº¥t cáº£ Window descendants (popup lÃ  Window con cá»§a ECUS5)
                    let cond_win = uia.create_property_condition(
                        UIProperty::ControlType,
                        Variant::from(ControlType::Window as i32),
                        None,
                    );
                    if let Ok(cw) = cond_win {
                        if let Ok(windows) = root.find_all(TreeScope::Descendants, &cw) {
                            for w in windows {
                                let name = w.get_name().unwrap_or_default();
                                // Tolerant match: contains "ThÃ´ng bÃ¡o" (leading/trailing space OK)
                                if !name.contains("ThÃ´ng bÃ¡o") { continue; }
                                // TÃ¬m button cÃ³ name chá»©a "OK" trong popup nÃ y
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
                                            // Match OK (cÃ³ thá»ƒ cÃ³ icon prefix, strip whitespace)
                                            if t == "OK" || t == "Ok" || t.contains("OK") {
                                                if let Ok(r) = b.get_bounding_rectangle() {
                                                    let cx = (r.get_left() + r.get_right()) / 2;
                                                    let cy = (r.get_top() + r.get_bottom()) / 2;
                                                    mouse_click_abs(cx, cy);
                                                    ui_log_info(format!(
                                                        "[popup/v268] Click OK popup '{}' táº¡i ({},{})",
                                                        name.trim(), cx, cy));
                                                    thread::sleep(Duration::from_millis(400));
                                                    return true;
                                                }
                                            }
                                        }
                                    }
                                }
                                // Dialog match nhÆ°ng khÃ´ng tÃ¬m Ä‘Æ°á»£c OK button â†’ log má»™t láº§n
                                if log_once {
                                    ui_log(LogLevel::Warn, format!(
                                        "[popup/v268] Tháº¥y popup '{}' nhÆ°ng chÆ°a tÃ¬m Ä‘Æ°á»£c button OK â€” retry",
                                        name.trim()));
                                    log_once = false;
                                }
                            }
                        }
                    }
                }
            }
            // Patch 37.63.45: 250â†’100ms. Popup "ÄÃ£ nháº­p xong"/"ÄÃ£ ghi xong" xuáº¥t hiá»‡n
            // theo thá»i Ä‘iá»ƒm GemBox parse xong (~15-20s), nhÆ°ng khi popup xuáº¥t hiá»‡n
            // thÃ¬ hiá»‡n ~instant â†’ cáº§n poll nhanh Ä‘á»ƒ click OK cÃ ng sá»›m cÃ ng tá»‘t.
            thread::sleep(Duration::from_millis(100));
        }
        false
    }

    /// Patch 37.49: TÃ¬m + click nÃºt "Chá»n file EXCEL..." / "Chá»n táº­p tin..." tá»« UIA ROOT.
    ///
    /// Root cause lá»—i "KhÃ´ng tÃ¬m tháº¥y button": Locator::attach scope button search vÃ o
    /// dialog window (con cá»§a ECUS5 main). Khi dialog modal gáº¯n parent khÃ¡c hoáº·c UIA tree
    /// chÆ°a settle â†’ find_button trong dialog tráº£ rá»—ng dÃ¹ nÃºt cÃ³ tháº­t.
    ///
    /// Fix: quÃ©t Táº¤T Cáº¢ Button tá»« root (toÃ n bá»™ windows), match name.contains(partial),
    /// click qua mouse. Retry tá»›i timeout. Dump tÃªn nÃºt náº¿u fail Ä‘á»ƒ cháº©n Ä‘oÃ¡n.
    /// Tráº£ true náº¿u click Ä‘Æ°á»£c.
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
                            // Thá»­ match
                            for b in &btns {
                                let bname = b.get_name().unwrap_or_default();
                                if partials.iter().any(|p| bname.contains(p)) {
                                    if let Ok(r) = b.get_bounding_rectangle() {
                                        let cx = (r.get_left() + r.get_right()) / 2;
                                        let cy = (r.get_top() + r.get_bottom()) / 2;
                                        // Bá» qua náº¿u rect = 0 (button áº©n/stale)
                                        if r.get_right() > r.get_left() && r.get_bottom() > r.get_top() {
                                            mouse_click_abs(cx, cy);
                                            ui_log_info(format!(
                                                "[choose_file] Click nÃºt '{}' táº¡i ({},{}) (tá»« root)",
                                                bname.trim(), cx, cy));
                                            thread::sleep(Duration::from_millis(400));
                                            return true;
                                        }
                                    }
                                }
                            }
                            // ChÆ°a match â€” dump 1 láº§n sau ~2s Ä‘á»ƒ biáº¿t tÃªn nÃºt thá»±c táº¿
                            if !dumped && start.elapsed().as_millis() > 2000 {
                                let names: Vec<String> = btns.iter()
                                    .filter_map(|b| b.get_name().ok())
                                    .filter(|n| !n.trim().is_empty())
                                    .collect();
                                ui_log(LogLevel::Warn, format!(
                                    "[choose_file] ChÆ°a tháº¥y nÃºt khá»›p {:?}. CÃ¡c nÃºt hiá»‡n cÃ³: [{}]",
                                    partials, names.join(" | ")));
                                dumped = true;
                            }
                        }
                    }
                }
            }
            // Patch 37.49: Sau ~3s root-scan chÆ°a Ä‘Æ°á»£c â†’ thá»­ AccessKey (Alt+<key>) 1 láº§n.
            // NÃºt "Chá»n file EXCEL..." cÃ³ AccessKey Alt+e â†’ báº¥m Alt+E má»Ÿ OS file dialog.
            if let Some(vk) = alt_key {
                if !alt_tried && start.elapsed().as_millis() > 3000 {
                    ui_log(LogLevel::Warn,
                        "[choose_file] Root-scan chÆ°a Ä‘Æ°á»£c â†’ thá»­ AccessKey Alt+<key>");
                    let _ = send_alt_combo(vk);
                    alt_tried = true;
                    thread::sleep(Duration::from_millis(800));
                    // Sau Alt+key, náº¿u OS file dialog má»Ÿ â†’ coi nhÆ° thÃ nh cÃ´ng
                    if find_file_dialog_hwnd().is_some() {
                        ui_log_info("[choose_file] Alt+<key> Ä‘Ã£ má»Ÿ OS file dialog");
                        return true;
                    }
                }
            }
            thread::sleep(Duration::from_millis(300));
        }
        false
    }

    /// Patch 37.45: Xá»­ lÃ½ popup sau Ghi/Thá»±c hiá»‡n theo version.
    /// - V268: popup OK-only â†’ wait_and_click_ok_popup trÆ°á»›c, fallback handle_all_popups.
    /// - V264 (vÃ  unknown): handle_all_popups nhÆ° cÅ©.
    fn handle_post_action_popup(&self, timeout_ms: u64) -> Result<Vec<HandledDialog>> {
        let ver = self.detect_ecus_version()
            .unwrap_or(EcusVersion::Unknown("?".into()));
        if matches!(ver, EcusVersion::V268) {
            // Thá»­ OK popup trÆ°á»›c (fast path cho v268)
            self.wait_and_click_ok_popup(timeout_ms.min(10_000));
            // Rá»“i handle_all_popups phÃ²ng cÃ²n popup khÃ¡c (chÃªnh lá»‡ch giÃ¡, v.v.)
            dialog::handle_all_popups(&self.uia, 10_000)
        } else {
            dialog::handle_all_popups(&self.uia, timeout_ms)
        }
    }

    /// Patch 37.44 â€” v6.0.268: Dialog "Nháº­p danh sÃ¡ch hÃ ng tá»« file Excel", nÃºt "Thá»±c hiá»‡n".
    fn import_hang_v268(&self, form: &Locator, xlsx_path: &Path) -> Result<()> {
        use crate::models::{ui_log, ui_log_info, LogLevel};
        self.check_stopped()?;
        // Patch 37.47.2: Dismiss form "HÃ ng tá» khai xuáº¥t/nháº­p" náº¿u lá»¡ má»Ÿ (tá»« click sai trÆ°á»›c Ä‘Ã³)
        self.dismiss_item_detail_form_if_open();
        ui_log_info("[import_hang/v268] Single-click grid trÆ°á»›c khi F6 (báº¯t buá»™c)");
        self.focus_danh_sach_hang_grid(form)?;
        thread::sleep(Duration::from_millis(500)); // Patch 37.47.2: 700â†’500ms (focus_grid Ä‘Ã£ cÃ³ 400ms settle)

        // Patch 37.51: Clear popup "Dá»¯ liá»‡u Ä‘Ã£ thay Ä‘á»•i..." (hoáº·c popup khÃ¡c) cÃ³ thá»ƒ hiá»‡n
        // SAU single-click grid vÃ  TRÆ¯á»šC F6 â€” cháº·n F6 khÃ´ng má»Ÿ Ä‘Æ°á»£c Import dialog.
        // Rule má»›i trong DEFAULT_RULES (patch 37.51) match "Dá»¯ liá»‡u Ä‘Ã£ thay Ä‘á»•i" â†’ ClickYes.
        let _ = dialog::handle_all_popups(&self.uia, 1500);

        ui_log_info("[import_hang/v268] Gá»­i F6");
        self.press_f6()?;
        // Patch 37.63.45/46: User confirm F6â†’dialog thÆ°á»ng máº¥t 2-3s (ECUS VB6 build modal).
        // Poll 80ms Ã— ~45 = max 3.6s, exit ngay khi dialog ready. TrÆ°á»›c Ä‘Ã¢y sleep 1200ms
        // cá»©ng (dialog chÆ°a ká»‹p má»Ÿ 50% case) â†’ retry path cháº¡y thÃªm ~2s. Giá» 3.6s timeout
        // bao phá»§ 95% case, khÃ´ng cáº§n retry.
        let dlg_opened_early = wait_attach("Nháº­p danh sÃ¡ch hÃ ng tá»« file Excel", 3600).is_ok();
        if !dlg_opened_early {
            // Dialog chÆ°a má»Ÿ sau 3.6s â†’ nhiá»u kháº£ nÄƒng popup cháº·n F6; clear rá»“i retry
            let _ = dialog::handle_all_popups(&self.uia, 500);
        }

        // Patch 37.47: Retry F6 náº¿u dialog khÃ´ng má»Ÿ (invoice trÆ°á»›c cÃ³ thá»ƒ Ä‘á»ƒ láº¡i
        // focus state xáº¥u â†’ F6 miss)
        let dlg = match Locator::attach("Nháº­p danh sÃ¡ch hÃ ng tá»« file Excel") {
            Ok(d) => d,
            Err(e) => {
                use crate::models::{ui_log, LogLevel};
                ui_log(LogLevel::Warn, format!(
                    "[import_hang/v268] Dialog khÃ´ng má»Ÿ láº§n 1 ({}), retry F6", e));
                thread::sleep(Duration::from_millis(500));
                // Patch 37.51: Clear popup báº±ng rule (ClickYes cho "Dá»¯ liá»‡u Ä‘Ã£ thay Ä‘á»•i")
                // TRÆ¯á»šC khi ESC â€” náº¿u khÃ´ng, ESC = Cancel sáº½ giá»¯ popup láº¡i.
                let _ = dialog::handle_all_popups(&self.uia, 2000);
                let _ = send_key(VK_ESCAPE); // fallback cho popup khÃ´ng match rule
                thread::sleep(Duration::from_millis(200));
                self.focus_danh_sach_hang_grid(form)?;
                thread::sleep(Duration::from_millis(400));
                let _ = dialog::handle_all_popups(&self.uia, 1500);
                self.press_f6()?;
                thread::sleep(Duration::from_millis(1500));
                let _ = dialog::handle_all_popups(&self.uia, 1500);
                Locator::attach("Nháº­p danh sÃ¡ch hÃ ng tá»« file Excel")?
            }
        };

        // Patch 37.49: Click "Chá»n file EXCEL..." báº±ng cÃ¡ch quÃ©t tá»« UIA ROOT
        // (khÃ´ng scope vÃ o dialog â€” fix lá»—i "KhÃ´ng tÃ¬m tháº¥y button" dÃ¹ nÃºt cÃ³ tháº­t).
        // Giá»¯ dlg Ä‘á»ƒ dÃ¹ng cho cÃ¡c bÆ°á»›c sau (set sheet, header, Thá»±c hiá»‡n, ÄÃ³ng).
        if !self.click_choose_file_from_root(&["Chá»n file EXCEL", "Chá»n file Excel"], Some(VK_E), 8000) {
            return Err(anyhow!("KhÃ´ng click Ä‘Æ°á»£c nÃºt 'Chá»n file EXCEL...' (quÃ©t tá»« root 8s + Alt+E)"));
        }
        // Patch 37.63.45: sleep(1200) â†’ poll OS file dialog 80ms Ã— ~40 = max 3s.
        // Dialog Windows Open thÆ°á»ng xuáº¥t hiá»‡n 200-500ms. Tiáº¿t kiá»‡m ~800ms/invoice.
        if wait_file_dialog_hwnd(3000).is_none() {
            ui_log(LogLevel::Warn, "[import_hang/v268] OS file dialog khÃ´ng má»Ÿ sau 3s â€” tiáº¿p tá»¥c dÃ¹ng type_file_path (cÃ³ thá»ƒ fail)");
        }

        // OS file dialog: nháº­p Ä‘Æ°á»ng dáº«n (dÃ¹ng chung helper, khÃ´ng phá»¥ thuá»™c version ECUS)
        self.type_file_path_in_open_dialog(xlsx_path)?;
        // Patch 37.63.45: sleep(1300) â†’ poll re-attach import dialog 80ms Ã— ~25 = max 2s.
        // Sau khi OS dialog Ä‘Ã³ng + VB6 load file list, import dialog sáºµn sÃ ng < 600ms.
        // Tiáº¿t kiá»‡m ~700ms/invoice.
        let dlg2 = wait_attach("Nháº­p danh sÃ¡ch hÃ ng tá»« file Excel", 2000)
            .unwrap_or(dlg);

        // Patch 37.50: Sau khi OS file dialog Ä‘Ã³ng (type_file_path_in_open_dialog), focus
        // cÃ³ thá»ƒ váº«n trÃªn nÃºt "Chá»n file EXCEL..." (nÃºt Ä‘Æ°á»£c activate bá»Ÿi Alt+E). Náº¿u gÃµ
        // BLIND thÃ¬ kÃ½ tá»± SPACE trong "Import Ecus" sáº½ activate láº¡i nÃºt â†’ OS file dialog
        // má»Ÿ láº¡i â†’ káº¹t pipeline. VÃ¬ váº­y:
        //   - set_sheet_combobox_v268 vÃ  set_header_row_edit_v268 Ä‘Ã£ rewrite Ä‘á»ƒ LUÃ”N
        //     mouse-click vÃ o vÃ¹ng combobox/edit TRÆ¯á»šC khi gÃµ (set focus rÃµ rÃ ng).
        //   - Náº¿u cáº£ 2 tráº£ false â†’ KHÃ”NG gÃµ BLIND fallback trong hÃ m nÃ y ná»¯a.
        //   - ThÃªm safety: trÆ°á»›c khi gá»i má»—i function, náº¿u phÃ¡t hiá»‡n OS file dialog Ä‘ang
        //     má»Ÿ báº¥t thÆ°á»ng (do Alt+E cÃ²n phÃ¡t huy tÃ¡c dá»¥ng, vÃ­ dá»¥) â†’ ESC Ä‘Ã³ng + re-attach.

        // Safety check #1: Ä‘áº£m báº£o khÃ´ng cÃ³ OS file dialog nÃ o Ä‘ang má»Ÿ trÆ°á»›c khi set sheet.
        if let Some(h) = find_file_dialog_hwnd() {
            ui_log(LogLevel::Warn, format!(
                "[import_hang/v268] OS file dialog cÃ²n má»Ÿ (hwnd={:#x}) trÆ°á»›c khi set sheet â†’ ESC Ä‘Ã³ng",
                h));
            let _ = send_key(VK_ESCAPE);
            thread::sleep(Duration::from_millis(600));
        }

        // Set "Chá»n tÃªn sheet:" combo = "Import Ecus"
        ui_log_info("[import_hang/v268] Set Chá»n tÃªn sheet = 'Import Ecus'");
        let sheet_ok = self.set_sheet_combobox_v268(&dlg2, "Import Ecus");
        if !sheet_ok {
            ui_log(LogLevel::Warn,
                "[import_hang/v268] set_sheet_combobox_v268 tráº£ false (Ä‘Ã£ cháº¡y má»i fallback geometric). \
                 Bá» qua gÃµ BLIND Ä‘á»ƒ trÃ¡nh bug má»Ÿ láº¡i OS dialog");
        }
        // Patch 37.50: KHÃ”NG press_tab tá»± Ä‘á»™ng ná»¯a â€” set_sheet_combobox_v268 Ä‘Ã£ Enter Ä‘á»ƒ
        // commit value; press_tab cÃ³ thá»ƒ di focus ra "Chá»n file EXCEL..." button.
        thread::sleep(Duration::from_millis(300));

        // Safety check #2: náº¿u sheet typing lá»¡ má»Ÿ láº¡i OS dialog, ESC Ä‘Ã³ng trÆ°á»›c khi set header.
        if let Some(h) = find_file_dialog_hwnd() {
            ui_log(LogLevel::Warn, format!(
                "[import_hang/v268] OS file dialog má»Ÿ láº¡i (hwnd={:#x}) SAU set sheet â†’ ESC Ä‘Ã³ng + continue",
                h));
            let _ = send_key(VK_ESCAPE);
            thread::sleep(Duration::from_millis(600));
            // Re-attach dialog sau khi ESC
            if let Ok(d) = Locator::attach("Nháº­p danh sÃ¡ch hÃ ng tá»« file Excel") {
                // Shadow dlg2 báº±ng assignment khÃ´ng Ä‘Æ°á»£c (immutable) â€” dÃ¹ng biáº¿n má»›i cho header.
                ui_log_info("[import_hang/v268] Re-attached dialog sau ESC OS dialog");
                drop(d); // dÃ¹ng dlg2 cÅ©, Locator má»›i chá»‰ Ä‘á»ƒ verify dialog cÃ²n má»Ÿ
            }
        }

        // Set "HÃ ng Ä‘áº§u tiÃªn trÃªn File Excel:" = "6"
        ui_log_info("[import_hang/v268] Set HÃ ng Ä‘áº§u tiÃªn trÃªn File Excel = '6'");
        let header_ok = self.set_header_row_edit_v268(&dlg2, "6");
        if !header_ok {
            ui_log(LogLevel::Warn,
                "[import_hang/v268] set_header_row_edit_v268 tráº£ false (Ä‘Ã£ cháº¡y má»i fallback). \
                 Bá» qua gÃµ BLIND Ä‘á»ƒ trÃ¡nh má»Ÿ láº¡i OS dialog");
        }
        thread::sleep(Duration::from_millis(300));

        // Safety check #3: trÆ°á»›c khi click Thá»±c hiá»‡n, Ä‘áº£m báº£o khÃ´ng cÃ³ OS dialog che.
        if let Some(h) = find_file_dialog_hwnd() {
            ui_log(LogLevel::Warn, format!(
                "[import_hang/v268] OS file dialog má»Ÿ báº¥t thÆ°á»ng (hwnd={:#x}) trÆ°á»›c Thá»±c hiá»‡n â†’ ESC Ä‘Ã³ng",
                h));
            let _ = send_key(VK_ESCAPE);
            thread::sleep(Duration::from_millis(600));
        }

        // Click "Thá»±c hiá»‡n" (v268 Ä‘á»•i tÃªn nÃºt tá»« "Ghi")
        self.check_stopped()?;
        ui_log_info("[import_hang/v268] Click 'Thá»±c hiá»‡n'");
        let mut submitted = false;
        if let Ok(btn) = dlg2.find_button_by_name("Thá»±c hiá»‡n") {
            if let Ok(r) = btn.get_bounding_rectangle() {
                let cx = (r.get_left() + r.get_right()) / 2;
                let cy = (r.get_top() + r.get_bottom()) / 2;
                mouse_click_abs(cx, cy);
                submitted = true;
            }
        }
        if !submitted {
            ui_log(LogLevel::Warn, "[import_hang/v268] KhÃ´ng tÃ¬m/click Ä‘Æ°á»£c 'Thá»±c hiá»‡n', fallback Enter");
            self.press_enter()?;
        }

        // Patch 37.45: v268 popup "ÄÃ£ nháº­p xong" cÃ³ nÃºt OK â†’ click rá»“i má»›i Ä‘Ã³ng dialog.
        // Patch 37.63.45: sleep(2000) â†’ sleep(400) + handle_post_action_popup báº£n thÃ¢n
        // Ä‘Ã£ poll 100ms cho OK popup (xem wait_and_click_ok_popup). GemBox parse xlsx
        // máº¥t ~15-20s khÃ´ng giáº£m Ä‘Æ°á»£c, nhÆ°ng sleep cá»©ng 2s trÆ°á»›c khi poll lÃ  dÆ°.
        thread::sleep(Duration::from_millis(400));
        let _ = self.handle_post_action_popup(20_000)?;

        // Click "ÄÃ³ng"
        let dlg_close = Locator::attach("Nháº­p danh sÃ¡ch hÃ ng tá»« file Excel").ok();
        let close_btn = dlg_close.as_ref()
            .and_then(|d| d.find_button_by_name("ÄÃ³ng").ok())
            .or_else(|| dlg2.find_button_by_name("ÄÃ³ng").ok());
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

    /// v268: Set combo "Chá»n tÃªn sheet:" â€” tÆ°Æ¡ng tá»± v264 nhÆ°ng pane name khÃ¡c.
    ///
    /// Patch 37.52: ThÃªm Approach -1 (INVOKE LIST ITEM Tá»ª ROOT) cháº¡y Äáº¦U TIÃŠN.
    /// PhÃ¡t hiá»‡n qua Accessibility Insights (user gá»­i 22/12): dialog v268 cÃ³ UIA tree
    ///   window 'Nháº­p danh sÃ¡ch hÃ ng tá»« file Excel'
    ///     â””â”€ group 'ThÃ´ng sá»‘'
    ///         â””â”€ combo box 'Chá»n tÃªn sheet:' (ControlType=ComboBox, Name="Chá»n tÃªn sheet:")
    ///            â””â”€ list 'Chá»n tÃªn sheet:'
    ///                â”œâ”€ list item 'master'
    ///                â”œâ”€ list item 'Import Ecus'   â† Invoke pattern cÃ³ sáºµn â†’ select
    ///                â””â”€ ...
    /// BUG CHÃNH: `dlg.form.find_all(TreeScope::Descendants, ...)` tráº£ vá» 0 elements
    /// (log 18:07:05 "tÃ¬m Ä‘Æ°á»£c 0 ComboBox"). dlg.form khÃ´ng search descendant Ä‘Æ°á»£c.
    /// WORKAROUND: Search tá»« UIA ROOT (toÃ n desktop), tÃ¬m ListItem Name="Import Ecus"
    /// rá»“i Invoke â€” bá» qua hoÃ n toÃ n dlg.form, khÃ´ng cáº§n click/focus, khÃ´ng má»Ÿ dropdown.
    ///
    /// Patch 37.50: REWRITE â€” Má»–I approach pháº£i tá»± CLICK vÃ o vÃ¹ng combobox
    /// TRÆ¯á»šC khi gÃµ. LÃ½ do: sau Alt+E (AccessKey cá»§a "Chá»n file EXCEL..."),
    /// focus bá»‹ ghim trÃªn nÃºt Ä‘Ã³; náº¿u gÃµ BLIND thÃ¬ kÃ½ tá»± SPACE trong "Import Ecus"
    /// sáº½ activate nÃºt â†’ OS file dialog má»Ÿ láº¡i â†’ káº¹t pipeline (bug user bÃ¡o 22/12).
    /// Pháº£i return true (vÃ  focus Ä‘Ãºng combobox) thÃ¬ import_hang_v268 má»›i an toÃ n.
    ///
    /// Patch 37.51: THÃŠM Approach 0 (ENUMERATION) â€” enumerate táº¥t cáº£
    /// ControlType.ComboBox descendants cá»§a dialog, chá»n combo Ä‘áº§u (sheet combo).
    /// Giá»¯ láº¡i lÃ m fallback nhÆ°ng á»Ÿ v268 hiá»‡n táº¡i dlg.form.find_all tráº£ 0 â†’ fallback.
    fn set_sheet_combobox_v268(&self, dlg: &Locator, value: &str) -> bool {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        use uiautomation::controls::ControlType;
        use uiautomation::types::{TreeScope, UIProperty};
        use uiautomation::variants::Variant;

        // â”€â”€ Approach -1 (Patch 37.53): TÃ¬m Group 'ThÃ´ng sá»‘' tá»« ROOT â†’ find ComboBox CHILD â”€â”€
        //
        // Dá»±a trÃªn log 18:21:33 user gá»­i 22/12: `Group 'ThÃ´ng sá»‘' cÃ³ 1 Edit children` âœ“
        // â†’ cÃ¹ng pattern nÃ y hoáº¡t Ä‘á»™ng cho ComboBox (Group cÃ³ cáº£ Edit header vÃ  ComboBox sheet).
        //
        // User workaround (gá»­i 22/12 18:22): "select vÃ o field input Chá»n tÃªn sheet: rá»“i gá»­i
        // phÃ­m V (mÅ©i tÃªn xuá»‘ng) Ä‘á»ƒ chuyá»ƒn Ä‘áº¿n sheet Import Ecus lÃ  xong".
        //
        // Flow (an toÃ n, deterministic):
        //   1. Click vÃ o vÃ¹ng edit cá»§a ComboBox (láº¥y rect tá»« UIA).
        //   2. Thá»­ ValuePattern set_value trÆ°á»›c (clean nháº¥t, náº¿u combo editable).
        //   3. Fallback keyboard: Click â†’ VK_DOWN (tá»« "master" default â†’ "Import Ecus") â†’ Enter.
        //
        // LÃ½ do ListItem Invoke tá»« ROOT fail: ListItems chá»‰ expose trong UIA tree khi
        // dropdown ÄANG Má»ž. áº¢nh 3 user gá»­i (Inspect) cÃ³ dropdown má»Ÿ nÃªn tháº¥y; code chÆ°a má»Ÿ
        // dropdown nÃªn find_first khÃ´ng ra. Workaround keyboard khÃ´ng cáº§n má»Ÿ dropdown qua UIA.
        if let Ok(uia) = uiautomation::UIAutomation::new() {
            if let Ok(root) = uia.get_root_element() {
                let g_cond_type = uia.create_property_condition(
                    UIProperty::ControlType,
                    Variant::from(ControlType::Group as i32),
                    None,
                );
                let g_cond_name = uia.create_property_condition(
                    UIProperty::Name,
                    Variant::from("ThÃ´ng sá»‘"),
                    None,
                );
                if let (Ok(gct), Ok(gcn)) = (g_cond_type, g_cond_name) {
                    if let Ok(g_cond) = uia.create_and_condition(gct, gcn) {
                        if let Ok(group) = root.find_first(TreeScope::Descendants, &g_cond) {
                            // Find ComboBox children/descendants cá»§a group 'ThÃ´ng sá»‘'
                            let cb_cond = uia.create_property_condition(
                                UIProperty::ControlType,
                                Variant::from(ControlType::ComboBox as i32),
                                None,
                            );
                            if let Ok(cc) = cb_cond {
                                let mut combos = group.find_all(TreeScope::Children, &cc)
                                    .unwrap_or_default();
                                if combos.is_empty() {
                                    // Fallback Descendants náº¿u Children scope miss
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
                                    "[sheet/v268] Group 'ThÃ´ng sá»‘' cÃ³ {} ComboBox", combos.len()));
                                if let Some(combo) = combos.first() {
                                    // Patch 37.55: BUG USER BÃO 22/12 18:47:
                                    //   - áº¢nh 3: sheet visual = "Import Ecus" âœ“
                                    //   - áº¢nh 4-5: Thá»±c hiá»‡n cháº¡y â†’ form LÆ¯U lÃ  "master" â†’ popup error
                                    //   - NguyÃªn nhÃ¢n: VK_DOWN Ä‘á»•i display OK nhÆ°ng VB6 chÆ°a commit vÃ o
                                    //     internal state (cáº§n LostFocus event). VK_RETURN sau Ä‘Ã³ cÃ³ thá»ƒ
                                    //     bá»‹ default button "Thá»±c hiá»‡n" nuá»‘t â†’ chÆ°a commit Ä‘Ã£ nháº¥n Thá»±c hiá»‡n.
                                    //
                                    // FIX: 3 lá»›p Ä‘á»ƒ Äáº¢M Báº¢O commit:
                                    //   Try 1: Má»Ÿ dropdown báº±ng F4 â†’ ListItem xuáº¥t hiá»‡n trong UIA tree
                                    //          â†’ Invoke ListItem "Import Ecus" qua UIA (clean UIA selection,
                                    //          fire Ä‘á»§ event cho VB6 commit).
                                    //   Try 2: Click + VK_DOWN + VK_TAB (Tab TRIGGER LostFocus â†’ commit,
                                    //          KHÃ”NG dÃ¹ng Enter â€” Enter bá»‹ Thá»±c hiá»‡n nuá»‘t).
                                    //   Try 3: ValuePattern set_value (VB6 cÃ³ false-success, cháº¡y cuá»‘i).

                                    if let Ok(r) = combo.get_bounding_rectangle() {
                                        let click_x = r.get_left() + 15;
                                        let click_y = (r.get_top() + r.get_bottom()) / 2;

                                        // â”€â”€ Try 1: Click + F4 (má»Ÿ dropdown) + UIA Invoke ListItem â”€â”€
                                        mouse_click_abs(click_x, click_y);
                                        thread::sleep(Duration::from_millis(250));
                                        let _ = send_key(VK_F4);  // open dropdown â€” now ListItems in UIA tree
                                        thread::sleep(Duration::from_millis(500));  // chá» dropdown populate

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
                                                                // Tab Ä‘á»ƒ trigger LostFocus (kÃ©p), báº£o Ä‘áº£m VB6 commit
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

                                        // Dropdown cÃ³ thá»ƒ cÃ²n má»Ÿ (Invoke fail) â†’ Esc Ä‘Ã³ng Ä‘á»ƒ Try 2 clean
                                        let _ = send_key(VK_ESCAPE);
                                        thread::sleep(Duration::from_millis(200));

                                        // â”€â”€ Try 2: Click + VK_DOWN + VK_TAB (Tab commit, KHÃ”NG Enter) â”€â”€
                                        mouse_click_abs(click_x, click_y);
                                        thread::sleep(Duration::from_millis(300));
                                        // VK_DOWN: "master" default â†’ "Import Ecus" (item thá»© 2)
                                        let _ = send_key(VK_DOWN);
                                        thread::sleep(Duration::from_millis(250));
                                        // Tab (KHÃ”NG Enter): trigger LostFocus â†’ VB6 commit value.
                                        // Enter bá»‹ default button "Thá»±c hiá»‡n" nuá»‘t â†’ chÆ°a commit Ä‘Ã£ nháº¥n Thá»±c hiá»‡n.
                                        let _ = send_key(VK_TAB);
                                        thread::sleep(Duration::from_millis(250));

                                        // Verify qua ValuePattern get_value â€” náº¿u váº«n "master" thÃ¬ retry 1 láº§n
                                        let cur = Locator::get_value(combo).unwrap_or_default();
                                        if cur.contains(value) {
                                            ui_log_info(format!(
                                                "[sheet/v268] Set '{}' qua Click+Down+Tab (verify OK: current='{}')",
                                                value, cur));
                                            return true;
                                        }
                                        ui_log(LogLevel::Warn, format!(
                                            "[sheet/v268] Click+Down+Tab fail â€” verify = '{}' (muá»‘n '{}'). Thá»­ Try 3 ValuePattern.",
                                            cur, value));

                                        // â”€â”€ Try 3 (cuá»‘i): ValuePattern set_value (VB6 cÃ³ false-success risk) â”€â”€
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
                                "[sheet/v268] KhÃ´ng tÃ¬m tháº¥y Group Name='ThÃ´ng sá»‘' tá»« ROOT");
                        }
                    }
                }
            }
        }

        // Helper: click vÃ o rect r (táº¡i tá»a Ä‘á»™ cx,cy tÃ¹y chá»n), Ctrl+A, Delete, gÃµ value, Enter chá»n item.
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

        // â”€â”€ Approach 0 (Patch 37.51): ENUMERATION â€” tÃ¬m Táº¤T Cáº¢ ComboBox trong dialog,
        //    pick first (sheet combo thÆ°á»ng lÃ  combo duy nháº¥t trong Import dialog).
        //    KHÃ”NG dá»±a vÃ o Name â†’ khÃ´ng bá»‹ phÃ¡ bá»Ÿi VB6 UIA tree thiáº¿u Name trÃªn label.
        if let Ok(cond) = dlg.uia.create_property_condition(
            UIProperty::ControlType,
            Variant::from(ControlType::ComboBox as i32),
            None,
        ) {
            if let Ok(combos) = dlg.form.find_all(TreeScope::Descendants, &cond) {
                // Sort theo (y, x) Ä‘á»ƒ láº¥y combo TOP-LEFT nháº¥t (thÆ°á»ng lÃ  sheet combo)
                let mut with_rect: Vec<(i32, i32, uiautomation::UIElement)> = combos.into_iter()
                    .filter_map(|c| c.get_bounding_rectangle().ok().map(|r|
                        (r.get_top(), r.get_left(), c)))
                    .collect();
                with_rect.sort_by_key(|(y, x, _)| (*y, *x));
                ui_log_info(format!(
                    "[sheet/v268] Enumeration: tÃ¬m Ä‘Æ°á»£c {} ComboBox trong dialog", with_rect.len()));
                if let Some((_, _, combo)) = with_rect.first() {
                    if let Ok(r) = combo.get_bounding_rectangle() {
                        // Click vÃ o vÃ¹ng edit (bÃªn trÃ¡i nÃºt arrow â€” chá»«a ~20px cho arrow)
                        let click_x = r.get_left() + 20;
                        let click_y = (r.get_top() + r.get_bottom()) / 2;
                        return click_and_type(click_x, click_y, "ENUM ComboBox[0]");
                    }
                }
            }
        }

        // â”€â”€ Approach 1: pane_name + Open button â†’ invoke dropdown + chá»n item theo UIA â”€â”€
        for pane_name in ["Chá»n tÃªn sheet:", "Chá»n tÃªn sheet"] {
            if let Ok(btn) = dlg.find_button_in_pane(pane_name, "Open") {
                let _ = Locator::invoke(&btn);
                thread::sleep(Duration::from_millis(300));
                if let Ok(item) = dlg.find_by_name_exact(value) {
                    if Locator::invoke(&item).is_ok() {
                        ui_log_info(format!("[sheet/v268] Chá»n item '{}' qua dropdown (pane '{}')",
                            value, pane_name));
                        return true;
                    }
                }
                // Dropdown Ä‘Ã£ má»Ÿ nhÆ°ng item khÃ´ng tÃ¬m tháº¥y â†’ ESC Ä‘Ã³ng, click vÃ¹ng edit bÃªn trÃ¡i arrow, gÃµ
                let _ = send_key(VK_ESCAPE);
                thread::sleep(Duration::from_millis(200));
                if let Ok(r) = btn.get_bounding_rectangle() {
                    let edit_x = r.get_left() - 25;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(edit_x, cy, "pane-open-btn â†’ edit-left");
                }
            }
        }

        // â”€â”€ Approach 2: find_edit_in_pane â”€â”€
        for pane_name in ["Chá»n tÃªn sheet:", "Chá»n tÃªn sheet"] {
            if let Ok(edit) = dlg.find_edit_in_pane(pane_name) {
                if let Ok(r) = edit.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(cx, cy, &format!("edit_in_pane '{}'", pane_name));
                }
            }
        }

        // â”€â”€ Approach 3: find_combobox_sibling_of_label (v264 strategy) â”€â”€
        for label_name in ["Chá»n tÃªn sheet:", "Chá»n tÃªn sheet"] {
            if let Ok(combo) = dlg.find_combobox_sibling_of_label(label_name, 0) {
                if let Ok(r) = combo.get_bounding_rectangle() {
                    // Click vÃ o vÃ¹ng edit (bÃªn trÃ¡i nÃºt arrow â€” chá»«a ~20px cho arrow bÃªn pháº£i)
                    let click_x = r.get_left() + 20;
                    let click_y = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(click_x, click_y,
                        &format!("combobox_sibling '{}'", label_name));
                }
            }
        }

        // â”€â”€ Approach 4: find_combobox_sibling_contains â”€â”€
        if let Ok(combo) = dlg.find_combobox_sibling_contains("Chá»n tÃªn sheet", 0) {
            if let Ok(r) = combo.get_bounding_rectangle() {
                let click_x = r.get_left() + 20;
                let click_y = (r.get_top() + r.get_bottom()) / 2;
                return click_and_type(click_x, click_y, "combobox_sibling_contains");
            }
        }

        // â”€â”€ Approach 5 (GEOMETRIC fallback): tÃ¬m label + click bÃªn pháº£i â”€â”€
        if let Ok(label) = dlg.find_label_contains("Chá»n tÃªn sheet") {
            if let Ok(r) = label.get_bounding_rectangle() {
                let click_x = r.get_right() + 40;
                let click_y = (r.get_top() + r.get_bottom()) / 2;
                ui_log(LogLevel::Warn, format!(
                    "[sheet/v268] DÃ¹ng geometric fallback: label rect=({},{},{},{})",
                    r.get_left(), r.get_top(), r.get_right(), r.get_bottom()));
                return click_and_type(click_x, click_y, "label-right");
            }
        }

        ui_log(LogLevel::Warn,
            "[sheet/v268] Táº¤T Cáº¢ approach fail â€” khÃ´ng tÃ¬m Ä‘Æ°á»£c combobox");
        false
    }

    /// v268: Set edit "HÃ ng Ä‘áº§u tiÃªn trÃªn File Excel:"
    ///
    /// Patch 37.52: ThÃªm Approach -1 (TÃŒM QUA GROUP 'ThÃ´ng sá»‘' Tá»ª ROOT).
    /// Inspect (áº£nh 2 user gá»­i 22/12) cho tháº¥y:
    ///   group 'ThÃ´ng sá»‘' cÃ³ children gá»“m 1 Edit Rá»–NG NAME (header row edit) vá»›i
    ///   BoundingRect l=1333,t=344,r=1385,b=364 (width=52, height=20).
    /// Group 'ThÃ´ng sá»‘' cÃ³ Name chÃ­nh xÃ¡c "ThÃ´ng sá»‘" â†’ tÃ¬m Ä‘Æ°á»£c tá»« root báº±ng Group+Name,
    /// rá»“i enumerate Edit children â†’ chá»‰ cÃ³ 1 Edit (header edit).
    /// BUG CHÃNH giá»‘ng sheet: dlg.form.find_all tráº£ 0 â†’ khÃ´ng search descendant Ä‘Æ°á»£c.
    /// WORKAROUND: Search tá»« UIA ROOT.
    ///
    /// Patch 37.50: REWRITE â€” Má»–I approach pháº£i tá»± CLICK vÃ o edit TRÆ¯á»šC khi gÃµ
    /// (cÃ¹ng lÃ½ do vá»›i set_sheet_combobox_v268 â€” trÃ¡nh gÃµ BLIND dáº«n tá»›i SPACE
    /// activate nÃºt "Chá»n file EXCEL..." vÃ  má»Ÿ láº¡i OS file dialog).
    fn set_header_row_edit_v268(&self, dlg: &Locator, value: &str) -> bool {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        use uiautomation::controls::ControlType;
        use uiautomation::types::{TreeScope, UIProperty};
        use uiautomation::variants::Variant;
        let label = "HÃ ng Ä‘áº§u tiÃªn trÃªn File Excel:";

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

        // â”€â”€ Approach -1 (Patch 37.52): TÃ¬m Group 'ThÃ´ng sá»‘' tá»« ROOT â†’ enumerate Edit children â”€â”€
        if let Ok(uia) = uiautomation::UIAutomation::new() {
            if let Ok(root) = uia.get_root_element() {
                let cond_type = uia.create_property_condition(
                    UIProperty::ControlType,
                    Variant::from(ControlType::Group as i32),
                    None,
                );
                let cond_name = uia.create_property_condition(
                    UIProperty::Name,
                    Variant::from("ThÃ´ng sá»‘"),
                    None,
                );
                if let (Ok(ct), Ok(cn)) = (cond_type, cond_name) {
                    if let Ok(cond) = uia.create_and_condition(ct, cn) {
                        if let Ok(group) = root.find_first(TreeScope::Descendants, &cond) {
                            // Enumerate Edit CHILDREN cá»§a group (chá»‰ 1 Edit = header row)
                            let edit_cond = uia.create_property_condition(
                                UIProperty::ControlType,
                                Variant::from(ControlType::Edit as i32),
                                None,
                            );
                            if let Ok(ec) = edit_cond {
                                if let Ok(edits) = group.find_all(TreeScope::Children, &ec) {
                                    ui_log_info(format!(
                                        "[header/v268] Group 'ThÃ´ng sá»‘' cÃ³ {} Edit children", edits.len()));
                                    if let Some(edit) = edits.first() {
                                        if let Ok(r) = edit.get_bounding_rectangle() {
                                            let cx = (r.get_left() + r.get_right()) / 2;
                                            let cy = (r.get_top() + r.get_bottom()) / 2;
                                            return click_and_type(cx, cy, "ROOT Group 'ThÃ´ng sá»‘' Edit[0]");
                                        }
                                    }
                                }
                                // Fallback: Descendants (náº¿u Children scope khÃ´ng báº¯t Ä‘Æ°á»£c)
                                if let Ok(ec2) = uia.create_property_condition(
                                    UIProperty::ControlType,
                                    Variant::from(ControlType::Edit as i32),
                                    None,
                                ) {
                                    if let Ok(edits2) = group.find_all(TreeScope::Descendants, &ec2) {
                                        ui_log_info(format!(
                                            "[header/v268] Group 'ThÃ´ng sá»‘' descendants cÃ³ {} Edit", edits2.len()));
                                        if let Some(edit) = edits2.first() {
                                            if let Ok(r) = edit.get_bounding_rectangle() {
                                                let cx = (r.get_left() + r.get_right()) / 2;
                                                let cy = (r.get_top() + r.get_bottom()) / 2;
                                                return click_and_type(cx, cy, "ROOT Group 'ThÃ´ng sá»‘' Edit[desc 0]");
                                            }
                                        }
                                    }
                                }
                            }
                        } else {
                            ui_log(LogLevel::Warn,
                                "[header/v268] KhÃ´ng tÃ¬m tháº¥y Group Name='ThÃ´ng sá»‘' tá»« ROOT");
                        }
                    }
                }
            }
        }

        // â”€â”€ Approach -0.5 (Patch 37.52): TÃ¬m text label 'HÃ ng Ä‘áº§u tiÃªn trÃªn File Excel:' tá»« ROOT â”€â”€
        // Inspect cho tháº¥y label nÃ y lÃ  Text element. TÃ¬m nÃ³ â†’ láº¥y rect â†’ click bÃªn pháº£i 20px
        // (giá»¯a label right edge vÃ  file-font-chá»¯ checkbox).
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
                                // Edit náº±m phÃ­a dÆ°á»›i label (theo Inspect áº£nh 2: label á»Ÿ trÃªn,
                                // edit á»Ÿ dÆ°á»›i trong cÃ¹ng group) HOáº¶C bÃªn pháº£i tÃ¹y layout.
                                // Thá»­ click bÃªn pháº£i trÆ°á»›c: label_right + 40px
                                let click_x = r.get_right() + 40;
                                let click_y = (r.get_top() + r.get_bottom()) / 2;
                                ui_log_info(format!(
                                    "[header/v268] Text label rect=({},{},{},{}) click pháº£i",
                                    r.get_left(), r.get_top(), r.get_right(), r.get_bottom()));
                                return click_and_type(click_x, click_y, "ROOT Text label 'HÃ ng Ä‘áº§u...' right");
                            }
                        }
                    }
                }
            }
        }

        // â”€â”€ Approach 0 (Patch 37.51): ENUMERATION â€” tÃ¬m Táº¤T Cáº¢ Edit, filter theo width,
        //    pick edit NHá»Ž vá»›i x lá»›n nháº¥t (= header row, bÃªn pháº£i sheet combo).
        //    KhÃ´ng dá»±a vÃ o Name â†’ robust khi VB6 UIA thiáº¿u Name trÃªn label.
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
                // Filter edit NHá»Ž (khÃ´ng pháº£i file path): width < 150
                let small_edits: Vec<_> = rows.iter()
                    .filter(|(_, _, w, _)| *w < 150)
                    .cloned()
                    .collect();
                // Trong cÃ¡c small edit, pick cÃ¡i cÃ³ X Lá»šN NHáº¤T (header náº±m bÃªn pháº£i sheet combo).
                // Náº¿u chá»‰ cÃ³ 1 small edit, Ä‘Ã³ chÃ­nh lÃ  header.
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
                // Náº¿u khÃ´ng cÃ³ small edit nÃ o (file path lÃ  edit duy nháº¥t), cÃ³ thá»ƒ header
                // chÆ°a render hoáº·c náº±m trong control khÃ¡c â†’ thá»­ pick Edit THá»¨ 2 báº¥t ká»³.
                let mut sorted = rows;
                sorted.sort_by_key(|(y, x, _, _)| (*y, *x));
                if sorted.len() >= 2 {
                    let (y, x, w, el) = &sorted[1];
                    ui_log_info(format!(
                        "[header/v268] Enumeration fallback â€” Edit[1] y={},x={},w={}", y, x, w));
                    if let Ok(r) = el.get_bounding_rectangle() {
                        let cx = (r.get_left() + r.get_right()) / 2;
                        let cy = (r.get_top() + r.get_bottom()) / 2;
                        return click_and_type(cx, cy, "ENUM Edit[1] fallback");
                    }
                }
            }
        }

        // â”€â”€ Approach 1: find_edit_by_name â”€â”€
        for name in [label, "HÃ ng Ä‘áº§u tiÃªn trÃªn File Excel"] {
            if let Ok(el) = dlg.find_edit_by_name(name) {
                if let Ok(r) = el.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(cx, cy, &format!("find_edit_by_name '{}'", name));
                }
            }
        }

        // â”€â”€ Approach 2: find_edit_after_label (exact) â”€â”€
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

        // â”€â”€ Approach 3: find_edit_after_label_contains (fuzzy, khÃ´ng colon) â”€â”€
        for n in 0..3 {
            if let Ok(el) = dlg.find_edit_after_label_contains("HÃ ng Ä‘áº§u tiÃªn trÃªn File Excel", n) {
                if let Ok(r) = el.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(cx, cy,
                        &format!("find_edit_after_label_contains n={}", n));
                }
            }
        }

        // â”€â”€ Approach 4: find_edit_in_pane â”€â”€
        for pane_name in [label, "HÃ ng Ä‘áº§u tiÃªn trÃªn File Excel"] {
            if let Ok(el) = dlg.find_edit_in_pane(pane_name) {
                if let Ok(r) = el.get_bounding_rectangle() {
                    let cx = (r.get_left() + r.get_right()) / 2;
                    let cy = (r.get_top() + r.get_bottom()) / 2;
                    return click_and_type(cx, cy,
                        &format!("find_edit_in_pane '{}'", pane_name));
                }
            }
        }

        // â”€â”€ Approach 5: find_edit_sibling_of_label â”€â”€
        if let Ok(el) = dlg.find_edit_sibling_of_label(label, 0) {
            if let Ok(r) = el.get_bounding_rectangle() {
                let cx = (r.get_left() + r.get_right()) / 2;
                let cy = (r.get_top() + r.get_bottom()) / 2;
                return click_and_type(cx, cy, "find_edit_sibling_of_label");
            }
        }

        // â”€â”€ Approach 6 (GEOMETRIC fallback): tÃ¬m label + click bÃªn pháº£i â”€â”€
        if let Ok(label_el) = dlg.find_label_contains("HÃ ng Ä‘áº§u tiÃªn trÃªn File Excel") {
            if let Ok(r) = label_el.get_bounding_rectangle() {
                let click_x = r.get_right() + 20;
                let click_y = (r.get_top() + r.get_bottom()) / 2;
                ui_log(LogLevel::Warn, format!(
                    "[header/v268] DÃ¹ng geometric fallback: label rect=({},{},{},{})",
                    r.get_left(), r.get_top(), r.get_right(), r.get_bottom()));
                return click_and_type(click_x, click_y, "label-right");
            }
        }

        ui_log(LogLevel::Warn,
            "[header/v268] Táº¤T Cáº¢ approach fail â€” khÃ´ng tÃ¬m Ä‘Æ°á»£c edit");
        false
    }

    /// Patch 37.44 â€” v6.0.264 (code gá»‘c).
    fn import_hang_v264(&self, form: &Locator, xlsx_path: &Path) -> Result<()> {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        self.check_stopped()?; // Patch 37.30: dá»«ng trÆ°á»›c khi má»Ÿ file dialog

        // Patch 37.57: giá»¯ legacy focus grid cho v264 (khÃ´ng Ä‘á»¥ng v268).
        // Patch 37.61: giáº£m sleep Ä‘á»‡m + poll attach + batched typing â€” tiáº¿t kiá»‡m ~5-6s/invoice.
        ui_log_info("[import_hang/v264] Click vÃ o vÃ¹ng grid trÆ°á»›c khi F6");
        self.focus_danh_sach_hang_grid_v264_legacy(form)?;
        thread::sleep(Duration::from_millis(250)); // Patch 37.61: 400â†’250

        ui_log_info("[import_hang/v264] Gá»­i F6");
        self.press_f6()?;
        // Patch 37.61: Poll attach dialog thay cho sleep cá»©ng 900ms.
        // F6 má»Ÿ dialog Import trong vÃ i trÄƒm ms â†’ attach ngay khi cÃ³, max wait 3s.
        let dlg = wait_attach("Nháº­p danh má»¥c hÃ ng tá»« táº­p tin", 3000)?;

        // Patch 37.54: v264 UIA attach scope Ä‘Ãºng dialog â†’ find_button_by_name "Chá»n táº­p tin..." work OK.
        // UIA Invoke trÃªn nÃºt nÃ y block (má»Ÿ OS file dialog modal). DÃ¹ng mouse click.
        let btn_choose = dlg.find_button_by_name("Chá»n táº­p tin...")?;
        match btn_choose.get_bounding_rectangle() {
            Ok(r) => {
                let cx = (r.get_left() + r.get_right()) / 2;
                let cy = (r.get_top() + r.get_bottom()) / 2;
                ui_log_info(format!(
                    "[import_hang] Mouse click 'Chá»n táº­p tin...' táº¡i ({},{})", cx, cy));
                mouse_click_abs(cx, cy);
            }
            Err(e) => {
                ui_log(LogLevel::Warn,
                    format!("[import_hang] KhÃ´ng láº¥y Ä‘Æ°á»£c rect btn_choose ({}), fallback UIA invoke", e));
                Locator::invoke(&btn_choose)?;
            }
        }
        // Patch 37.61: khÃ´ng sleep cá»©ng 1200ms á»Ÿ Ä‘Ã¢y â€” type_file_path_in_open_dialog_fast
        // tá»± poll file dialog HWND bÃªn trong.

        // Patch 37.61: dÃ¹ng FAST version (SendInput batch + poll).
        // Giáº£m time type path 130 chars tá»« ~1.3s xuá»‘ng ~50ms.
        self.type_file_path_in_open_dialog_fast(xlsx_path)?;
        // Patch 37.61: Poll re-attach dialog thay cho sleep cá»©ng 1300ms.
        // Sau file load, dialog Import quay láº¡i; file xlsx template ~1MB â†’ load ~0.5-1.5s.
        let dlg2 = match wait_attach("Nháº­p danh má»¥c hÃ ng tá»« táº­p tin", 3000) {
            Ok(d) => d,
            Err(e) => {
                ui_log(LogLevel::Warn,
                    format!("[import_hang] Re-attach dlg fail ({}), dÃ¹ng dlg cÅ©", e));
                return self.fill_import_fields_fallback(&dlg);
            }
        };

        ui_log_info("[import_hang] Set Sheet chá»©a dá»¯ liá»‡u = 'Import Ecus'");
        let sheet_set = self.set_sheet_combobox(&dlg2, "Import Ecus");
        if !sheet_set {
            ui_log(LogLevel::Warn,
                "[import_hang] UIA fail â†’ fallback keyboard: gÃµ 'Import Ecus' vÃ o focus");
            let _ = send_ctrl_a();
            let _ = send_key(VK_DELETE);
            let _ = send_text_batched("Import Ecus"); // Patch 37.61: batched
        }
        let _ = self.press_tab();
        thread::sleep(Duration::from_millis(200)); // Patch 37.61: 400â†’200

        ui_log_info("[import_hang] Set HÃ ng Ä‘áº§u chá»©a dá»¯ liá»‡u = '6'");
        // Re-attach báº±ng poll Ä‘á»ƒ cháº¯c cháº¯n dialog cÃ²n (max 1s vÃ¬ dialog cháº¯c cháº¯n Ä‘ang má»Ÿ).
        let dlg_for_header = wait_attach("Nháº­p danh má»¥c hÃ ng tá»« táº­p tin", 1000)
            .unwrap_or_else(|e| {
                ui_log(LogLevel::Warn, format!("[import_hang] Re-attach cho header fail ({}), dÃ¹ng dlg2", e));
                Locator::attach("Nháº­p danh má»¥c hÃ ng tá»« táº­p tin")
                    .or_else(|_| Locator::attach("Nháº­p danh má»¥c hÃ ng"))
                    .unwrap_or_else(|_| {
                        panic!("[import_hang] KhÃ´ng re-attach Ä‘Æ°á»£c dialog cho header edit")
                    })
            });

        let header_set = self.set_header_row_edit(&dlg_for_header, "6");
        if !header_set {
            ui_log(LogLevel::Warn,
                "[import_hang] HÃ ng Ä‘áº§u: táº¥t cáº£ UIA strategy fail. Dump elements chá»©a 'HÃ ng Ä‘áº§u':");
            self.dump_labels_containing(&dlg_for_header, "hÃ ng Ä‘áº§u");
            self.dump_labels_containing(&dlg_for_header, "hang dau");

            ui_log(LogLevel::Warn,
                "[import_hang] Fallback: tÃ¬m label geometry â†’ click + type '6'");
            let clicked = self.click_edit_right_of_label(&dlg_for_header, "HÃ ng Ä‘áº§u chá»©a dá»¯ liá»‡u");
            if clicked {
                thread::sleep(Duration::from_millis(150)); // Patch 37.61: 200â†’150
                let _ = send_ctrl_a();
                let _ = send_key(VK_DELETE);
                let _ = send_char('6');
            } else {
                ui_log(LogLevel::Warn,
                    "[import_hang] Geometry fallback cÅ©ng fail â†’ Tab + gÃµ '6'");
                let _ = self.press_tab();
                thread::sleep(Duration::from_millis(100)); // Patch 37.61: 150â†’100
                let _ = send_ctrl_a();
                let _ = send_key(VK_DELETE);
                let _ = send_char('6');
            }
        }
        let _ = self.press_tab();
        thread::sleep(Duration::from_millis(150)); // Patch 37.61: 300â†’150

        // Patch 37.11: Click Ghi qua MOUSE CLICK (UIA Invoke block 60s).
        self.check_stopped()?;
        ui_log_info("[import_hang] Click Ghi Ä‘á»ƒ import (mouse click)");
        let mut ghi_clicked = false;
        if let Ok(btn_ghi) = dlg2.find_button_by_name("Ghi") {
            if let Ok(r) = btn_ghi.get_bounding_rectangle() {
                let cx = (r.get_left() + r.get_right()) / 2;
                let cy = (r.get_top() + r.get_bottom()) / 2;
                ui_log_info(format!("[import_hang] Mouse click Ghi táº¡i ({},{})", cx, cy));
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
            ui_log(LogLevel::Warn, "[import_hang] KhÃ´ng tÃ¬m/click Ä‘Æ°á»£c Ghi, fallback Enter");
            self.press_enter()?;
        }

        // Patch 37.61: giáº£m sleep chá» popup 2000â†’800ms (handle_all_popups tá»± chá» 20s).
        thread::sleep(Duration::from_millis(800));
        let _ = dialog::handle_all_popups(&self.uia, 20_000)?;

        // Click ÄÃ³ng (re-attach Ä‘á»ƒ trÃ¡nh stale)
        let dlg_close = Locator::attach("Nháº­p danh má»¥c hÃ ng tá»« táº­p tin").ok();
        let close_btn = dlg_close.as_ref()
            .and_then(|d| d.find_button_by_name("ÄÃ³ng").ok())
            .or_else(|| dlg2.find_button_by_name("ÄÃ³ng").ok())
            .or_else(|| dlg.find_button_by_name("ÄÃ³ng").ok());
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

    /// Patch 37.3: Set ComboBox "Sheet chá»©a dá»¯ liá»‡u" = value. Tráº£ true náº¿u thÃ nh cÃ´ng.
    /// Thá»­: ComboBox fuzzy â†’ ComboBox exact â†’ Edit fuzzy â†’ Edit exact.
    /// Má»—i variant: set_value qua ValuePattern, fail thÃ¬ keyboard typing.
    /// Patch 37.6: Set "Sheet chá»©a dá»¯ liá»‡u" theo Ä‘Ãºng UIA tree thá»±c.
    /// Theo Accessibility Insights: pane 'Sheet chá»©a dá»¯ liá»‡u:' cÃ³ children [edit '', button 'Open'].
    /// Chiáº¿n lÆ°á»£c:
    ///   1. pane_exact('Sheet chá»©a dá»¯ liá»‡u:') â†’ find Edit child
    ///   2. pane_contains('Sheet chá»©a dá»¯ liá»‡u') â†’ find Edit child
    ///   3. Legacy combo/edit sibling fallback
    fn set_sheet_combobox(&self, dlg: &Locator, value: &str) -> bool {
        use crate::models::{ui_log, LogLevel, ui_log_info};

        // ---- Approach 1: Click dropdown button "Open" trong pane, chá»n item ----
        let dropdown_panes = [
            ("pane_exact", "Sheet chá»©a dá»¯ liá»‡u:"),
            ("pane_no_colon", "Sheet chá»©a dá»¯ liá»‡u"),
        ];
        for (label, pane_name) in dropdown_panes {
            // TÃ¬m button "Open" trong pane
            let btn_res = if label == "pane_exact" {
                dlg.find_button_in_pane(pane_name, "Open")
            } else {
                dlg.find_button_in_pane_contains(pane_name, "Open")
            };
            match btn_res {
                Ok(btn) => {
                    ui_log_info(format!("[sheet] Found dropdown button via {}", label));
                    // Click dropdown button báº±ng Invoke
                    if let Err(e) = Locator::invoke(&btn) {
                        ui_log(LogLevel::Warn, format!("[sheet] Invoke dropdown fail: {}, try click", e));
                        // Fallback: click tá»a Ä‘á»™
                        if let Ok(r) = get_rect(&btn) {
                            let cx = r.x + r.w / 2;
                            let cy = r.y + r.h / 2;
                            mouse_click_abs(cx, cy);
                        }
                    }
                    thread::sleep(Duration::from_millis(400));

                    // Patch 37.29: Bá»Ž select_dropdown_item (quÃ©t cáº£ desktop Descendants
                    // ~6s nhÆ°ng Invoke trÃªn VB6 ListItem khÃ´ng thá»±c sá»± select â†’ háº§u nhÆ°
                    // luÃ´n fail). GÃµ keyboard tháº³ng â€” vá»‘n Ä‘Ã£ lÃ  path hoáº¡t Ä‘á»™ng.
                    ui_log_info("[sheet] Dropdown má»Ÿ â†’ gÃµ keyboard chá»n item");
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

        // ---- Approach 2 (fallback cÅ©): ValuePattern + keyboard typing ----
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
                0 => dlg.find_edit_in_pane("Sheet chá»©a dá»¯ liá»‡u:"),
                1 => dlg.find_edit_in_pane_contains("Sheet chá»©a dá»¯ liá»‡u"),
                2 => dlg.find_combobox_sibling_contains("Sheet chá»©a dá»¯ liá»‡u", 0),
                3 => dlg.find_combobox_sibling_of_label("Sheet chá»©a dá»¯ liá»‡u:", 0),
                _ => dlg.find_edit_after_label_contains("Sheet chá»©a dá»¯ liá»‡u", 0),
            };
            match res {
                Ok(el) => {
                    ui_log_info(format!("[sheet] edit matched via {}", name));
                    let _ = el.set_focus();
                    thread::sleep(Duration::from_millis(200));
                    // Keyboard typing trá»±c tiáº¿p (khÃ´ng dÃ¹ng ValuePattern vÃ¬ VB6 false success)
                    let _ = send_ctrl_a();
                    let _ = send_key(VK_DELETE);
                    thread::sleep(Duration::from_millis(50));
                    for ch in value.chars() { let _ = send_char(ch); }
                    thread::sleep(Duration::from_millis(150));
                    // Tab Ä‘á»ƒ commit LostFocus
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

    /// Patch 37.14: Chá»n item trong dropdown list Ä‘ang má»Ÿ.
    /// Scan táº¥t cáº£ descendants cá»§a dialog tÃ¬m ListItem hoáº·c element cÃ³ Name = value.
    fn select_dropdown_item(&self, _dlg: &Locator, value: &str) -> bool {
        use crate::models::ui_log_info;
        use uiautomation::types::TreeScope;
        // TÃ¬m ListItem cÃ³ Name match â€” scan tá»« root vÃ¬ VB6 dropdown lÃ  popup window riÃªng
        if let Ok(uia) = uiautomation::UIAutomation::new() {
            if let Ok(root) = uia.get_root_element() {
                if let Ok(cond) = uia.create_true_condition() {
                    if let Ok(all) = root.find_all(TreeScope::Descendants, &cond) {
                        for el in all {
                            if let Ok(name) = el.get_name() {
                                if name.trim() == value.trim() {
                                    ui_log_info(format!("[sheet] Found dropdown item '{}', clicking", name));
                                    // Thá»­ Invoke qua Locator
                                    if Locator::invoke(&el).is_ok() {
                                        return true;
                                    }
                                    // Fallback: click tá»a Ä‘á»™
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

    /// Patch 37.6: Set "HÃ ng Ä‘áº§u chá»©a dá»¯ liá»‡u" = value.
    /// Theo UIA Inspect: Edit CÃ“ Name = "HÃ ng Ä‘áº§u chá»©a dá»¯ liá»‡u:" â†’ find trá»±c tiáº¿p.
    /// Patch 37.10: ValuePattern "false success" trÃªn VB6 â†’ luÃ´n fallback keyboard
    /// sau set_value, verify báº±ng get_value. Náº¿u váº«n trá»‘ng â†’ keyboard typing.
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
                0 => dlg.find_edit_by_name("HÃ ng Ä‘áº§u chá»©a dá»¯ liá»‡u:"),
                1 => dlg.find_edit_by_name("HÃ ng Ä‘áº§u chá»©a dá»¯ liá»‡u"),
                2 => dlg.find_edit_in_pane("HÃ ng Ä‘áº§u chá»©a dá»¯ liá»‡u:"),
                3 => dlg.find_edit_in_pane_contains("HÃ ng Ä‘áº§u chá»©a dá»¯ liá»‡u"),
                4 => dlg.find_edit_after_label_contains("HÃ ng Ä‘áº§u chá»©a dá»¯ liá»‡u", 0),
                _ => dlg.find_edit_after_label("HÃ ng Ä‘áº§u chá»©a dá»¯ liá»‡u:", 0),
            };
            match res {
                Ok(el) => {
                    ui_log_info(format!("[header] matched via {}", name));
                    let _ = el.set_focus();
                    thread::sleep(Duration::from_millis(200));

                    // Thá»­ ValuePattern trÆ°á»›c
                    let mut written = false;
                    if Locator::set_value(&el, value).is_ok() {
                        // Verify: Ä‘á»c láº¡i giÃ¡ trá»‹ â€” VB6 "false success" tráº£ OK nhÆ°ng field trá»‘ng
                        thread::sleep(Duration::from_millis(100));
                        let cur = Locator::get_value(&el).unwrap_or_default();
                        if cur.contains(value) {
                            ui_log_info(format!("[header] ValuePattern OK, verify = '{}'", cur));
                            written = true;
                        } else {
                            ui_log(LogLevel::Warn,
                                format!("[header] ValuePattern 'false success': set OK nhÆ°ng read = '{}', fallback keyboard", cur));
                        }
                    }

                    if !written {
                        // Keyboard typing â€” click vÃ o element trÆ°á»›c Ä‘á»ƒ cháº¯c cháº¯n focus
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
    /// Chá»‰ dÃ¹ng dlg cÅ©, cÃ¹ng logic nhÆ°ng khÃ´ng cÃ³ dlg2.
    fn fill_import_fields_fallback(&self, dlg: &Locator) -> Result<()> {
        use crate::models::{ui_log, LogLevel, ui_log_info};
        ui_log_info("[import_hang] Fallback: dÃ¹ng dlg cÅ© (cÃ³ thá»ƒ stale)");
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
        // Tab commit HÃ ng Ä‘áº§u value
        let _ = self.press_tab();
        thread::sleep(Duration::from_millis(300));
        // Mouse click Ghi (khÃ´ng UIA Invoke)
        let mut ghi_ok = false;
        if let Ok(btn_ghi) = dlg.find_button_by_name("Ghi") {
            if let Ok(r) = btn_ghi.get_bounding_rectangle() {
                mouse_click_abs((r.get_left()+r.get_right())/2, (r.get_top()+r.get_bottom())/2);
                ghi_ok = true;
            }
        }
        if !ghi_ok {
            ui_log(LogLevel::Warn, "[import_hang] fallback: khÃ´ng find Ghi rect, Enter");
            self.press_enter()?;
        }
        thread::sleep(Duration::from_millis(2000));
        let _ = dialog::handle_all_popups(&self.uia, 20_000)?;
        if let Ok(close_btn) = dlg.find_button_by_name("ÄÃ³ng") {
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
    /// Root cause Patch 37.7: dialog file picker khÃ´ng á»Ÿ foreground khi Ctrl+L báº¯n tá»›i
    /// â†’ hotkey Ä‘i vÃ o ECUS5 main hoáº·c tool, khÃ´ng Ä‘i vÃ o file dialog. Folder path
    /// typing Ä‘i vÃ o Ã´ sai â†’ file dialog giá»¯ nguyÃªn default path (last-used) â†’ Enter
    /// pick file tá»« folder CÅ¨ (invoice khÃ¡c). Cross-pollution bug.
    ///
    /// Giáº£i phÃ¡p: dÃ¹ng Win32 EnumWindows + SendMessageTimeout Ä‘á»ƒ tÃ¬m HWND cá»§a file
    /// dialog, SetForegroundWindow force nÃ³ foreground, THEN Ctrl+L. Giá» Ctrl+L
    /// CHáº®C CHáº®N Ä‘i vÃ o file dialog.
    ///
    /// Flow:
    ///   1. Chá» file dialog má»Ÿ
    ///   2. Find HWND cá»§a file dialog (title contains "Chá»n táº­p tin" / "Open" / "Má»Ÿ")
    ///   3. SetForegroundWindow + BringWindowToTop
    ///   4. Ctrl+L â†’ focus address bar
    ///   5. Ctrl+A + Delete + type folder + Enter navigate
    ///   6. Re-attach dialog, find file name edit, type file name, Enter
    fn type_file_path_in_open_dialog(&self, path: &Path) -> Result<()> {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        ui_log_info(format!("[open_dialog] GÃµ path: {}", path.display()));
        thread::sleep(Duration::from_millis(1200));  // chá» dialog má»Ÿ xong

        let folder = path.parent()
            .ok_or_else(|| anyhow!("Path khÃ´ng cÃ³ parent folder: {}", path.display()))?;
        let file_name = path.file_name()
            .ok_or_else(|| anyhow!("Path khÃ´ng cÃ³ file name: {}", path.display()))?
            .to_string_lossy()
            .to_string();
        let folder_str = folder.to_string_lossy().to_string();

        // â”€â”€â”€ Step 1-3: Find file dialog HWND + bring to foreground â”€â”€â”€
        let dlg_hwnd = find_file_dialog_hwnd();
        if let Some(hwnd_raw) = dlg_hwnd {
            ui_log_info(format!("[open_dialog] Step 1: TÃ¬m Ä‘Æ°á»£c file dialog HWND={:#x}", hwnd_raw));
            bring_hwnd_foreground(hwnd_raw);
            thread::sleep(Duration::from_millis(250));
        } else {
            ui_log(LogLevel::Warn,
                "[open_dialog] KHÃ”NG tÃ¬m Ä‘Æ°á»£c file dialog HWND â€” Ctrl+L cÃ³ thá»ƒ miss".to_string());
        }

        // â”€â”€â”€ Step 4: Ctrl+L â†’ focus address bar â”€â”€â”€
        ui_log_info("[open_dialog] Step 4: Ctrl+L focus address bar");
        send_ctrl_l()?;
        thread::sleep(Duration::from_millis(300));

        // â”€â”€â”€ Step 5: Ctrl+A + Delete + type folder + Enter â”€â”€â”€
        send_ctrl_a()?;
        thread::sleep(Duration::from_millis(50));
        send_key(VK_DELETE)?;
        thread::sleep(Duration::from_millis(50));
        ui_log_info(format!("[open_dialog] Step 5: gÃµ folder = {}", folder_str));
        for ch in folder_str.chars() {
            send_char(ch)?;
        }
        thread::sleep(Duration::from_millis(250));

        ui_log_info("[open_dialog] Enter navigate");
        self.press_enter()?;
        thread::sleep(Duration::from_millis(900));  // Patch 37.31: cáº¯t bá»›t (attach bÃªn dÆ°á»›i tá»± chá»)

        // â”€â”€â”€ Step 6-7: Re-bring foreground + find file name edit + type + Enter â”€â”€â”€
        // Sau navigate, foreground state cÃ³ thá»ƒ Ä‘á»•i â€” bring láº¡i
        if let Some(hwnd_raw) = find_file_dialog_hwnd() {
            bring_hwnd_foreground(hwnd_raw);
            thread::sleep(Duration::from_millis(200));
        }

        let dlg2 = Locator::attach("Chá»n táº­p tin")
            .or_else(|_| Locator::attach("Open"))
            .or_else(|_| Locator::attach("Má»Ÿ"))
            .ok();

        let edit = dlg2.as_ref().and_then(|fo| {
            fo.find_edit_after_label("TÃªn tá»‡p:", 0)
                .or_else(|_| fo.find_edit_after_label("TÃªn táº­p tin:", 0))
                .or_else(|_| fo.find_edit_after_label("File name:", 0))
                .or_else(|_| fo.find_edit_after_label("File &name:", 0))
                .ok()
        });

        if let Some(edit) = edit {
            ui_log_info(format!("[open_dialog] Step 6: focus file name edit, gÃµ CHá»ˆ '{}'", file_name));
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
            ui_log(LogLevel::Warn, "[open_dialog] KhÃ´ng tÃ¬m tháº¥y file name edit, fallback Tab + gÃµ");
            self.press_tab()?;
            thread::sleep(Duration::from_millis(200));
            for ch in file_name.chars() {
                send_char(ch)?;
            }
            thread::sleep(Duration::from_millis(300));
        }

        ui_log_info("[open_dialog] Step 7: Enter má»Ÿ file");
        self.press_enter()?;
        Ok(())
    }

    /// Patch 37.61: FAST version cá»§a type_file_path_in_open_dialog â€” dÃ¹ng cho v264 only.
    /// KhÃ¡c vá»›i báº£n gá»‘c:
    ///   - `send_text_batched` thay cho loop `send_char` Ã— 10ms â†’ tiáº¿t kiá»‡m ~1.3s cho path dÃ i
    ///   - `wait_file_dialog_hwnd` poll thay cho sleep cá»©ng 1200ms
    ///   - `wait_attach` poll dialog sau navigate thay cho sleep cá»©ng 900ms
    ///   - CÃ¡c sleep Ä‘á»‡m nhá» giáº£m ~50%
    /// v268 váº«n gá»i hÃ m gá»‘c type_file_path_in_open_dialog, khÃ´ng bá»‹ áº£nh hÆ°á»Ÿng.
    fn type_file_path_in_open_dialog_fast(&self, path: &Path) -> Result<()> {
        use crate::models::{ui_log_info, ui_log, LogLevel};
        ui_log_info(format!("[open_dialog/fast] GÃµ path: {}", path.display()));

        let folder = path.parent()
            .ok_or_else(|| anyhow!("Path khÃ´ng cÃ³ parent folder: {}", path.display()))?;
        let file_name = path.file_name()
            .ok_or_else(|| anyhow!("Path khÃ´ng cÃ³ file name: {}", path.display()))?
            .to_string_lossy()
            .to_string();
        let folder_str = folder.to_string_lossy().to_string();

        // â”€â”€â”€ Step 1-3: Poll file dialog HWND (tá»‘i Ä‘a 1500ms) + foreground â”€â”€â”€
        if let Some(hwnd_raw) = wait_file_dialog_hwnd(1500) {
            ui_log_info(format!("[open_dialog/fast] Step 1: HWND={:#x}", hwnd_raw));
            bring_hwnd_foreground(hwnd_raw);
            thread::sleep(Duration::from_millis(150));
        } else {
            ui_log(LogLevel::Warn,
                "[open_dialog/fast] KHÃ”NG tÃ¬m Ä‘Æ°á»£c file dialog HWND trong 1.5s â€” Ctrl+L cÃ³ thá»ƒ miss".to_string());
        }

        // â”€â”€â”€ Step 4: Ctrl+L â†’ focus address bar â”€â”€â”€
        send_ctrl_l()?;
        thread::sleep(Duration::from_millis(150));

        // â”€â”€â”€ Step 5: Ctrl+A + Delete + BATCHED type folder + Enter â”€â”€â”€
        send_ctrl_a()?;
        thread::sleep(Duration::from_millis(30));
        send_key(VK_DELETE)?;
        thread::sleep(Duration::from_millis(30));
        send_text_batched(&folder_str)?;

        ui_log_info("[open_dialog/fast] Enter navigate");
        self.press_enter()?;
        // Poll dialog Ä‘á»ƒ xÃ¡c nháº­n navigate xong (tá»‘i Ä‘a 1500ms)
        let _ = wait_file_dialog_hwnd(1500);

        // â”€â”€â”€ Step 6-7: Re-bring foreground + find file name edit + BATCHED type + Enter â”€â”€â”€
        if let Some(hwnd_raw) = find_file_dialog_hwnd() {
            bring_hwnd_foreground(hwnd_raw);
            thread::sleep(Duration::from_millis(120));
        }

        let dlg2 = Locator::attach("Chá»n táº­p tin")
            .or_else(|_| Locator::attach("Open"))
            .or_else(|_| Locator::attach("Má»Ÿ"))
            .ok();

        let edit = dlg2.as_ref().and_then(|fo| {
            fo.find_edit_after_label("TÃªn tá»‡p:", 0)
                .or_else(|_| fo.find_edit_after_label("TÃªn táº­p tin:", 0))
                .or_else(|_| fo.find_edit_after_label("File name:", 0))
                .or_else(|_| fo.find_edit_after_label("File &name:", 0))
                .ok()
        });

        if let Some(edit) = edit {
            ui_log_info(format!("[open_dialog/fast] Step 6: focus file name edit, gÃµ '{}'", file_name));
            edit.set_focus()?;
            thread::sleep(Duration::from_millis(120));
            send_ctrl_a()?;
            thread::sleep(Duration::from_millis(30));
            send_key(VK_DELETE)?;
            thread::sleep(Duration::from_millis(30));
            send_text_batched(&file_name)?;
        } else {
            ui_log(LogLevel::Warn, "[open_dialog/fast] KhÃ´ng tÃ¬m tháº¥y file name edit, fallback Tab + gÃµ");
            self.press_tab()?;
            thread::sleep(Duration::from_millis(120));
            send_text_batched(&file_name)?;
        }

        ui_log_info("[open_dialog/fast] Step 7: Enter má»Ÿ file");
        self.press_enter()?;
        Ok(())
    }

    // Patch 37.40: Check stop TRÆ¯á»šC má»i key send Ä‘á»ƒ user cancel cÃ³ hiá»‡u lá»±c giá»¯a
    // cÃ¡c setter, khÃ´ng pháº£i chá» háº¿t nhÃ³m field.
    fn press_tab(&self) -> Result<()> { self.check_stopped()?; send_key(VK_TAB) }
    fn press_enter(&self) -> Result<()> { self.check_stopped()?; send_key(VK_RETURN) }
    fn press_f2(&self) -> Result<()> { self.check_stopped()?; send_key(VK_F2) }
    fn press_f6(&self) -> Result<()> { self.check_stopped()?; send_key(VK_F6) }

    fn send_text(&self, text: &str) -> Result<()> {
        // Patch 37.40: Check stop trÆ°á»›c loop + sau má»—i 10 kÃ½ tá»± (Ä‘á»‹a chá»‰ dÃ i ~80 chars)
        self.check_stopped()?;
        for (i, ch) in text.chars().enumerate() {
            if i > 0 && i % 10 == 0 { self.check_stopped()?; }
            send_char(ch)?;
        }
        Ok(())
    }
}

fn attach_form_with_retry(title_contains: &str) -> Result<Locator> {
    // Patch 37.63.45: TrÆ°á»›c Ä‘Ã¢y sleep(500ms) Ã— 10 = max 5s nhÆ°ng LUÃ”N sleep 500ms
    // trÆ°á»›c attempt Ä‘áº§u â†’ form má»Ÿ nhanh (300ms) váº«n pháº£i chá» 500ms â†’ lÃ£ng phÃ­.
    // Giá» poll 80ms Ã— 100 = max 8s, exit ngay khi form sáºµn sÃ ng. Tiáº¿t kiá»‡m ~400ms/invoice
    // Ã— 5 invoice = ~2s/JOB (Ã—2 vÃ¬ open_eda + open_ida má»—i khi switchFlow).
    let deadline = std::time::Instant::now() + Duration::from_millis(8000);
    // Attempt NGAY láº­p tá»©c trÆ°á»›c khi sleep â€” náº¿u form má»Ÿ sáºµn do action trÆ°á»›c (vd. menu
    // click xá»­ lÃ½ trong < 80ms) thÃ¬ return luÃ´n. DÃ¹ng luÃ´n káº¿t quáº£ nÃ y Ä‘á»ƒ khá»Ÿi táº¡o last_err
    // (trÃ¡nh gÃ¡n None thá»«a khÃ´ng bao giá» Ä‘á»c tá»›i).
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
    Err(last_err.unwrap_or_else(|| anyhow!("KhÃ´ng attach Ä‘Æ°á»£c form {} sau 8s", title_contains)))
}

fn ensure_window_maximized(form: &Locator) -> Result<()> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{IsZoomed, ShowWindow, SW_MAXIMIZE};
    let hwnd_raw = form.native_hwnd()
        .ok_or_else(|| anyhow!("KhÃ´ng láº¥y Ä‘Æ°á»£c HWND cá»§a form Ä‘á»ƒ check maximize"))?;
    let hwnd = HWND(hwnd_raw);
    unsafe {
        if !IsZoomed(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            // Patch 37.63.46: 400â†’150ms. SW_MAXIMIZE lÃ  OS call tá»©c thÃ¬;
            // 150ms Ä‘á»§ Ä‘á»ƒ WM_SIZE propagate + VB6 reflow layout basics.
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
const VK_E: u16 = 0x45; // Patch 37.49: Alt+E = AccessKey nÃºt "Chá»n file EXCEL..." (v268)
const VK_I: u16 = 0x49; // Phase #11: Alt+I = AccessKey nÃºt "In TK" (fallback khi find by name fail)
const VK_ESCAPE: u16 = 0x1B;
const VK_MENU: u16 = 0x12;
const VK_T: u16 = 0x54;
#[allow(dead_code)] const VK_C: u16 = 0x43;  // Patch 37.18: Alt+C Ä‘á»ƒ Ä‘Ã³ng form
const VK_F4: u16 = 0x73;                      // Patch 37.43: Alt+F4 fallback close form
const VK_CONTROL: u16 = 0x11;
const VK_END: u16 = 0x23;
const VK_NEXT: u16 = 0x22;
const VK_HOME: u16 = 0x24;   // Patch 37.19: Home â†’ scroll form lÃªn Ä‘áº§u
const VK_PRIOR: u16 = 0x21;  // Patch 37.19: Page Up
const VK_A: u16 = 0x41;
const VK_L: u16 = 0x4C;
const VK_DELETE: u16 = 0x2E;
const VK_DOWN: u16 = 0x28;  // Arrow Down
pub const VK_H: u16 = 0x48;  // HANDOFF v6 Phase #1: Alt+H menu He thong

/// Patch 37.10: Block keyboard+mouse input tá»« user khi tool Ä‘ang thao tÃ¡c.
/// BlockInput(TRUE) cháº·n táº¥t cáº£ physical input (keyboard + mouse) nhÆ°ng KHÃ”NG cháº·n
/// SendInput programmatic â†’ tool váº«n gÃµ Ä‘Æ°á»£c, user khÃ´ng can thiá»‡p.
/// YÃªu cáº§u: process pháº£i cÃ³ quyá»n UIPI (thÆ°á»ng OK khi cháº¡y as admin hoáº·c cÃ¹ng privilege).
/// LuÃ´n gá»i unblock_user_input() khi xong (ká»ƒ cáº£ khi panic â€” dÃ¹ng Drop guard).
fn block_user_input() {
    use windows::Win32::UI::Input::KeyboardAndMouse::BlockInput;
    use crate::models::ui_log_info;
    unsafe {
        match BlockInput(true) {
            Ok(()) => {
                ui_log_info("[block_input] ÄÃ£ block keyboard+mouse user".to_string());
            }
            Err(e) => {
                use crate::models::{ui_log, LogLevel};
                ui_log(LogLevel::Warn,
                    format!("[block_input] BlockInput(true) fail ({}). CÃ³ thá»ƒ thiáº¿u admin rights", e));
            }
        }
    }
}

fn unblock_user_input() {
    use windows::Win32::UI::Input::KeyboardAndMouse::BlockInput;
    use crate::models::ui_log_info;
    unsafe {
        let _ = BlockInput(false);
        ui_log_info("[block_input] ÄÃ£ unblock keyboard+mouse user".to_string());
    }
}

/// RAII guard: auto unblock khi drop (ká»ƒ cáº£ panic).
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

/// Patch 37.22: KÃ©o-tháº£ chuá»™t (nháº¥n giá»¯ trÃ¡i â†’ di â†’ tháº£) theo toáº¡ Ä‘á»™ mÃ n hÃ¬nh tuyá»‡t Ä‘á»‘i.
/// DÃ¹ng Ä‘á»ƒ kÃ©o thumb cá»§a scrollbar lÃªn Ä‘á»‰nh trong 1 thao tÃ¡c.
/// Di chuyá»ƒn theo nhiá»u bÆ°á»›c nhá» Ä‘á»ƒ control nháº­n diá»‡n Ä‘Æ°á»£c drag (khÃ´ng "nháº£y cÃ³c").
fn mouse_drag_abs(x_from: i32, y_from: i32, x_to: i32, y_to: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    let (sw, sh) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    if sw <= 0 || sh <= 0 { return; }

    // Gá»­i 1 mouse event táº¡i (x,y) vá»›i flags cho trÆ°á»›c (toáº¡ Ä‘á»™ normalize 0..65535).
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

    // 1. Vá» Ä‘iá»ƒm báº¯t Ä‘áº§u rá»“i nháº¥n giá»¯ chuá»™t trÃ¡i trÃªn thumb
    send(x_from, y_from, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE);
    thread::sleep(Duration::from_millis(60));
    send(x_from, y_from, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_LEFTDOWN);
    thread::sleep(Duration::from_millis(150));

    // 2. KÃ©o lÃªn theo 25 bÆ°á»›c nhá»
    let steps = 25;
    for i in 1..=steps {
        let x = x_from + (x_to - x_from) * i / steps;
        let y = y_from + (y_to - y_from) * i / steps;
        send(x, y, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE);
        thread::sleep(Duration::from_millis(20));
    }

    // 3. Giá»¯ 1 nhá»‹p á»Ÿ Ä‘á»‰nh rá»“i tháº£
    thread::sleep(Duration::from_millis(100));
    send(x_to, y_to, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_MOVE);
    send(x_to, y_to, MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_LEFTUP);
}

pub fn send_alt_combo(vk: u16) -> Result<()> {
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

/// Patch 37.19: Ctrl+Home â†’ scroll container form vá» Ä‘áº§u (ngÆ°á»£c vá»›i send_ctrl_end).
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

/// Ctrl+L â€” focus address bar cá»§a Windows file dialog (standard Explorer shortcut).
/// DÃ¹ng trong type_file_path_in_open_dialog Ä‘á»ƒ trÃ¡nh pháº£i locate breadcrumb qua UIA
/// (breadcrumb lÃ  ToolBar vá»›i nhiá»u button, khÃ³ find exact).
/// Patch 37.9: TÃ¬m HWND cá»§a file dialog hiá»‡n Ä‘ang má»Ÿ.
/// DÃ¹ng EnumWindows + SendMessageTimeout (khÃ´ng block) Ä‘á»ƒ lá»c top-level windows
/// theo title. Title match: "Chá»n táº­p tin" (VN) / "Open" (EN) / "Má»Ÿ" (VN alt).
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
        let matches = title.contains("Chá»n táº­p tin")
            || title == "Open"
            || title.starts_with("Open ")
            || title == "Má»Ÿ"
            || title.starts_with("Má»Ÿ ");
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

/// Patch 37.18: TÃ¬m HWND cá»§a cá»­a sá»• ECUS5-VNACCS main (Ä‘á»ƒ bring foreground trÆ°á»›c khi click menu).
/// Match title chá»©a "ECUS5" hoáº·c "ECUS5-VNACCS".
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

/// Phase #11: TÃ¬m HWND top-level window cÃ³ title CHá»¨A `needle` (case-insensitive).
/// DÃ¹ng Ä‘á»ƒ tÃ¬m cá»­a sá»• Excel/WPS/LibreOffice Ä‘ang má»Ÿ file "ToKhaiHQ7...".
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

/// Phase #11: Gá»­i WM_CLOSE tá»›i window (non-blocking â€” nhÆ° báº¥m nÃºt X top-right).
fn close_window_by_hwnd(hwnd: isize) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
    unsafe {
        let _ = PostMessageW(HWND(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// Phase #11/#12/#18: TÃ¬m file export ToKhaiHQ7N_/X_ Ä‘Ãºng ÄUÃ”I cáº§n (`want_ext`) Má»šI NHáº¤T.
///  - NHáº¬P: want_ext = ".xlsx" (báº£n xÃ¡c nháº­n ná»™i dung; bá» .xls phÃ¢n luá»“ng).
///  - XUáº¤T: want_ext = ".xls"  (In TK xuáº¥t chá»‰ ra 1 file .xls 97-2003 = báº£n xÃ¡c nháº­n).
/// LÆ°u Ã½: ends_with(".xls") KHÃ”NG khá»›p ".xlsx" (4 kÃ½ tá»± cuá»‘i lÃ  "xlsx"), nÃªn tÃ¡ch Ä‘Ãºng.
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

/// Phase #12: XÃ³a Táº¤T Cáº¢ file prefix* (cáº£ .xls láº«n .xlsx) trong temp sau khi Ä‘Ã£ láº¥y.
/// Cáº§n xÃ³a vÃ¬ má»—i láº§n In TK ra file TÃŠN GIá»NG NHAU â†’ khÃ´ng xÃ³a sáº½ nháº§m á»Ÿ láº§n sau.
/// Tráº£ vá» sá»‘ file Ä‘Ã£ xÃ³a.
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

/// Patch 37.9: Force 1 HWND lÃªn foreground.
/// DÃ¹ng combo SetForegroundWindow + BringWindowToTop + ShowWindow(SW_RESTORE)
/// Ä‘á»ƒ cháº¯c cháº¯n cá»­a sá»• nháº­n keyboard input.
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
/// Gá»­i N chars trong ÃT call SendInput (chia batch 10 chars + 3ms giá»¯a) thay vÃ¬
/// 1 call/char + 10ms sleep. Giáº£m thá»i gian type 130 chars tá»« ~1.3s xuá»‘ng ~50ms.
/// DÃ¹ng cho type file path trong Open dialog (v264 only â€” khÃ´ng Ä‘á»¥ng v268).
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
    thread::sleep(Duration::from_millis(50)); // settle cuá»‘i
    Ok(())
}

/// Patch 37.61: Poll Locator::attach vá»›i interval ngáº¯n thay vÃ¬ sleep cá»©ng.
/// Tráº£ vá» dialog ngay khi attach thÃ nh cÃ´ng, hoáº·c Err sau timeout_ms.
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

/// Patch 37.61: Poll find_file_dialog_hwnd vá»›i interval ngáº¯n.
/// Tráº£ HWND ngay khi dialog má»Ÿ, hoáº·c None sau timeout.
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






