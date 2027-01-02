//! Locate UI control trong ECUS theo structural tree (parent-child) ưu tiên,
//! geometry (cùng Y + bên phải) làm fallback.
//!
//! Patch 33: TẮT CACHE (debug mode) — mỗi lần fill là lookup fresh.
//! Khi pipeline stable có thể bật lại cache trong cached_or_find().

#![cfg(windows)]

use anyhow::{anyhow, Result};
use std::cell::RefCell;
use std::collections::HashMap;
use std::time::Duration;
use uiautomation::controls::ControlType;
use uiautomation::types::{TreeScope, UIProperty};
use uiautomation::{UIAutomation, UIElement};

// ═══════════════════════════════════════════════════════════════════════
// Patch 37.63.48 (Phase #4): Thread-local cache chia sẻ qua invoice
// ═══════════════════════════════════════════════════════════════════════
// Trước đây mỗi lần `automation::run()` tạo EcusDriver + Locator mới → mọi cache
// per-Locator (snapshot, scroll_cache) bị reset giữa 2 invoice dù form window
// HWND không đổi. Kết quả: pay 3-4s UIA find_all cho MỖI invoice.
//
// Thread-local cache (sống qua lifetime thread worker) key theo HWND → survive
// qua toàn bộ JOB. Chỉ bị xoá khi:
//   - invalidate_snapshot() được gọi (switch_to_tab, fallback paths)
//   - Form reference stale (form đóng/mở lại → HWND khác)
thread_local! {
    /// Scrollbar + thumb UIElement cache theo HWND form.
    static SCROLL_CACHE_BY_HWND: RefCell<HashMap<isize, (UIElement, UIElement)>>
        = RefCell::new(HashMap::new());
    /// Patch 37.63.50 (Phase #6): FormSnapshot cache theo (HWND, tab_name).
    /// Trước đây key chỉ HWND → switch_to_tab clear mất cache → invoice kế tiếp
    /// rebuild snapshot 4s. Giờ cache per tab: TTC → cache[(H,TTC)], TTC2 →
    /// cache[(H,TTC2)]. Quay lại TTC từ invoice sau → HIT cache cũ.
    static SNAPSHOT_CACHE_BY_HWND_TAB: RefCell<HashMap<(isize, String), FormSnapshot>>
        = RefCell::new(HashMap::new());
}

/// Patch 37.63.48: Lấy scrollbar + thumb đã cache cho HWND form.
/// Trả None nếu chưa cache hoặc HWND=0 (không hợp lệ).
pub fn get_cached_scroll(hwnd: isize) -> Option<(UIElement, UIElement)> {
    if hwnd == 0 { return None; }
    SCROLL_CACHE_BY_HWND.with(|c| c.borrow().get(&hwnd).cloned())
}
pub fn set_cached_scroll(hwnd: isize, pair: (UIElement, UIElement)) {
    if hwnd == 0 { return; }
    SCROLL_CACHE_BY_HWND.with(|c| { c.borrow_mut().insert(hwnd, pair); });
}
pub fn clear_cached_scroll(hwnd: isize) {
    if hwnd == 0 { return; }
    SCROLL_CACHE_BY_HWND.with(|c| { c.borrow_mut().remove(&hwnd); });
}

pub struct Locator {
    pub uia: UIAutomation,
    pub form: UIElement,
    cache: RefCell<HashMap<String, UIElement>>,
    /// Patch 37.26: Snapshot 1-lần của toàn bộ cây form để tránh quét lại UIA
    /// (find_all Descendants) cho MỖI field. Xem FormSnapshot + ensure_snapshot.
    /// Patch 37.63.48: Giờ chỉ là L1 cache (per-Locator); L2 shared cache ở
    /// thread_local SNAPSHOT_CACHE_BY_HWND_TAB.
    snapshot: RefCell<Option<FormSnapshot>>,
    /// Patch 37.63.50: Tab đang hiển thị — dùng làm 1 phần key của cache L2
    /// (snapshot của tab A ≠ snapshot của tab B vì field khác nhau). Mặc định
    /// "Thông tin chung" (tab đầu khi mở form). switch_to_tab update giá trị này.
    current_tab: RefCell<String>,
}

/// Patch 37.26: Ảnh chụp các element của form tại 1 thời điểm.
///  - `edits`: tất cả ô Edit kèm rect (cho geometry match).
///  - `named`: mọi element có Name kèm rect (cho tra label).
/// Rect ở đây CHỈ dùng để so khớp TƯƠNG ĐỐI (label ↔ edit cùng hàng) nên dù form
/// có auto-scroll đồng đều thì khớp vẫn đúng; thao tác click toạ độ luôn đọc
/// get_bounding_rectangle() tươi trên element, không dùng rect cache này.
/// Patch 37.63.48: Clone để share qua thread-local cache (UIElement::clone là
/// COM AddRef ~0 cost).
#[derive(Clone)]
struct FormSnapshot {
    edits: Vec<(Rect, UIElement)>,
    named: Vec<(String, Rect, UIElement)>,
}

#[derive(Debug, Clone, Copy)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn right(&self) -> i32 { self.x + self.w }
    pub fn bottom(&self) -> i32 { self.y + self.h }
    pub fn center_y(&self) -> i32 { self.y + self.h / 2 }
}

pub fn get_rect(el: &UIElement) -> Result<Rect> {
    let r = el.get_bounding_rectangle()?;
    Ok(Rect {
        x: r.get_left(),
        y: r.get_top(),
        w: r.get_width(),
        h: r.get_height(),
    })
}

impl Locator {
    pub fn new(uia: UIAutomation, form: UIElement) -> Self {
        Self {
            uia, form,
            cache: RefCell::new(HashMap::new()),
            snapshot: RefCell::new(None),
            current_tab: RefCell::new("Thông tin chung".to_string()),
        }
    }

    /// Patch 37.63.50: Update tab tag hiện tại — gọi từ switch_to_tab trong ecus.rs.
    /// Tab tag là 1 phần key của SNAPSHOT_CACHE_BY_HWND_TAB: ensure_snapshot sẽ
    /// lookup cache theo (HWND, current_tab), save snapshot mới dưới cùng key.
    pub fn set_current_tab(&self, tab_name: &str) {
        *self.current_tab.borrow_mut() = tab_name.to_string();
    }

    /// Patch 37.26: Xoá snapshot — gọi sau mỗi lần scroll form / đổi tab / TK Mới
    /// để lần tra field kế tiếp dựng lại ảnh chụp mới.
    /// Patch 37.63.50 (Phase #6): CHỈ clear LOCAL (self.snapshot), KHÔNG clear
    /// shared cache. Shared cache keyed theo (HWND, tab_name) — khi quay lại tab
    /// cũ sẽ hit cache. Nếu snapshot stale thật sự (vd element reference bị kill),
    /// L2 load → validate first edit fail → auto clear + rebuild.
    /// Dùng cho switch_to_tab (trước clear cả shared → mất cache invoice sau).
    pub fn invalidate_snapshot(&self) {
        self.snapshot.borrow_mut().take();
    }

    /// Patch 37.63.50: Clear CẢ local + shared cache cho (HWND, current_tab).
    /// Dùng khi KNOW CHẮC cache stale: element ValuePattern fail, form reset manual.
    /// Không dùng cho switch_to_tab (đó là flow bình thường, snapshot tab cũ còn giá trị).
    pub fn invalidate_snapshot_full(&self) {
        self.snapshot.borrow_mut().take();
        if let Some(hwnd) = self.native_hwnd() {
            let tab = self.current_tab.borrow().clone();
            SNAPSHOT_CACHE_BY_HWND_TAB.with(|c| { c.borrow_mut().remove(&(hwnd, tab)); });
        }
    }

    /// Patch 37.26: Dựng snapshot nếu chưa có — chỉ quét UIA đúng 1 LẦN
    /// (find_all Descendants) thay vì mỗi field quét lại nhiều lần.
    /// Patch 37.63.48/50: L2 cache key theo (HWND, current_tab). Tab A snapshot
    /// không dùng được cho tab B (field khác), nhưng dùng được cho tab A ở invoice sau.
    fn ensure_snapshot(&self) -> Result<()> {
        let already = self.snapshot.borrow().is_some();
        if already {
            return Ok(());
        }

        let hwnd = self.native_hwnd().unwrap_or(0);
        let tab = self.current_tab.borrow().clone();

        // L2 cache check (thread-local, per (HWND, tab), survives qua invoices)
        if hwnd != 0 {
            let cached = SNAPSHOT_CACHE_BY_HWND_TAB.with(|c|
                c.borrow().get(&(hwnd, tab.clone())).cloned());
            if let Some(snap) = cached {
                // Validate nhẹ: edit đầu tiên còn alive? (stale → clear + rebuild)
                let stale = snap.edits.first()
                    .map(|(_, el)| el.get_bounding_rectangle().is_err())
                    .unwrap_or(true);
                if !stale {
                    *self.snapshot.borrow_mut() = Some(snap);
                    return Ok(());
                }
                // Stale → xoá shared cache cho (HWND, tab), build mới
                SNAPSHOT_CACHE_BY_HWND_TAB.with(|c| {
                    c.borrow_mut().remove(&(hwnd, tab.clone()));
                });
            }
        }

        // Build fresh
        let cond = self.uia.create_true_condition()?;
        let all = self.form.find_all(TreeScope::Descendants, &cond)
            .map_err(|e| anyhow!("ensure_snapshot find_all fail: {}", e))?;

        let mut edits = Vec::new();
        let mut named = Vec::new();
        for el in all {
            let rect = match get_rect(&el) { Ok(r) => r, Err(_) => continue };
            if let Ok(ct) = el.get_control_type() {
                if (ct as i32) == (ControlType::Edit as i32) {
                    edits.push((rect, el.clone()));
                }
            }
            if let Ok(name) = el.get_name() {
                if !name.is_empty() {
                    named.push((name, rect, el));
                }
            }
        }
        let snap = FormSnapshot { edits, named };
        // Lưu vào L2 cache theo (HWND, tab)
        if hwnd != 0 {
            SNAPSHOT_CACHE_BY_HWND_TAB.with(|c| {
                c.borrow_mut().insert((hwnd, tab), snap.clone());
            });
        }
        *self.snapshot.borrow_mut() = Some(snap);
        Ok(())
    }

    pub fn attach(form_title_contains: &str) -> Result<Self> {
        let uia = UIAutomation::new()?;
        let root = uia.get_root_element()?;
        let main_window = find_child_window_contains(&uia, &root, "ECUS5")
            .ok_or_else(|| anyhow!("Không tìm thấy cửa sổ ECUS5 — đã mở chưa?"))?;
        let form = find_descendant_window_contains(&uia, &main_window, form_title_contains)
            .ok_or_else(|| anyhow!("Không tìm thấy form '{}' — đã mở chưa?", form_title_contains))?;
        Ok(Self::new(uia, form))
    }

    pub fn attach_main_only() -> Result<Self> {
        let uia = UIAutomation::new()?;
        let root = uia.get_root_element()?;
        let cond = uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::Window as i32),
            None,
        )?;
        let all = root.find_all(TreeScope::Children, &cond)?;
        for w in all {
            if let Ok(name) = w.get_name() {
                if name.contains("ECUS5") {
                    return Ok(Self::new(uia, w));
                }
            }
        }
        Err(anyhow!("Không tìm thấy cửa sổ ECUS5"))
    }

    pub fn invoke_name(&self, name: &str) -> Result<()> {
        let el = self.find_by_name_exact(name)?;
        Self::invoke(&el)
    }

    /// HANDOFF v6 (Phase #1): đọc Value (ValuePattern) của 1 element tìm theo Name.
    /// Dùng cho DataItem của grid trong window "Export, Import tờ khai" — mỗi row có
    /// item tên `Số TT Row{n}` với Value = STT tờ khai.
    pub fn get_value_by_name(&self, name: &str) -> Result<String> {
        let el = self.find_by_name_exact(name)?;
        Self::get_value(&el)
    }

    /// HANDOFF v6 (Phase #7): tìm TẤT CẢ element matching Name=`name` (descendants).
    /// Dùng khi có nhiều element cùng tên (vd thumb "Position" của scrollbar ngang+dọc).
    pub fn find_all_by_name(&self, name: &str) -> Result<Vec<UIElement>> {
        let cond = self.uia.create_property_condition(
            UIProperty::Name,
            uiautomation::variants::Variant::from(name),
            None,
        )?;
        self.form.find_all(TreeScope::Descendants, &cond)
            .map_err(|e| anyhow!("find_all_by_name('{}') fail: {}", name, e))
    }

    /// Phase #11: Kiểm tra nhanh 1 element theo Name có tồn tại hay chưa — KHÔNG build
    /// snapshot. Dùng cho poll chờ grid reload sau khi đổi radio: find_first 1 element
    /// (UIA short-circuit ngay khi thấy match đầu tiên) rẻ hơn NHIỀU so với
    /// `invalidate_snapshot_full()` + `find_by_name_exact()` — vốn build lại full
    /// snapshot (find_all Descendants toàn form) ở MỖI vòng poll (~3-4s/lần).
    pub fn exists_by_name_live(&self, name: &str) -> bool {
        let cond = match self.uia.create_property_condition(
            UIProperty::Name,
            uiautomation::variants::Variant::from(name),
            None,
        ) {
            Ok(c) => c,
            Err(_) => return false,
        };
        self.form.find_first(TreeScope::Descendants, &cond).is_ok()
    }

    /// Phase #11: Liệt kê mọi Name trong snapshot HIỆN TẠI bắt đầu bằng `prefix`.
    /// Dùng để biết grid đang có đúng những row index nào (vd "Số TT Row0".."Số TT
    /// Row12") → tick loop chỉ probe các row tồn tại, tránh 1 lần `find_first`
    /// not-found (full tree traversal ~1-2s) khi probe tới row cuối+1.
    /// Yêu cầu snapshot đã/đang build (ensure_snapshot gọi bên trong).
    pub fn names_with_prefix_snapshot(&self, prefix: &str) -> Vec<String> {
        if self.ensure_snapshot().is_err() {
            return Vec::new();
        }
        match self.snapshot.borrow().as_ref() {
            Some(s) => {
                let mut v: Vec<String> = s
                    .named
                    .iter()
                    .map(|(n, _, _)| n)
                    .filter(|n| n.starts_with(prefix))
                    .cloned()
                    .collect();
                v.sort();
                v.dedup();
                v
            }
            None => Vec::new(),
        }
    }

    /// Phase #11: Chờ + attach 1 dialog TOP-LEVEL (message box / shell folder dialog)
    /// trong 1 bước — thay cho cặp `wait_for_window()` rồi `Locator::attach()` (quét 2
    /// lần) ở xml_export.
    ///
    /// Khác `attach()`: KHÔNG quét descendants của main ECUS window (form Export +
    /// grid vài trăm row → mỗi lần quét ~1.5-2s, khiến dialog đã hiện vẫn bị phát hiện
    /// chậm 5-7s). Dialog của ECUS ("Chọn thư mục", "Thông báo") là top-level window
    /// (child của desktop root) nên quét `root.children` (ControlType=Window) rẻ hơn
    /// nhiều. Dùng lại 1 `UIAutomation` qua toàn bộ poll. Match kiểu CONTAINS + trim
    /// để chịu được leading space (vd ' Thông báo').
    ///
    /// Fallback an toàn: khi đã quá nửa timeout mà top-level chưa thấy → thử `attach()`
    /// theo descendant (hành vi cũ) 1 lần, phòng cây UIA máy user đặt dialog làm
    /// descendant của main window.
    pub fn wait_and_attach_toplevel(title: &str, timeout: Duration) -> Result<Self> {
        let start = std::time::Instant::now();
        let deadline = start + timeout;
        let half = timeout / 2;
        let uia = UIAutomation::new()?;
        let root = uia.get_root_element()?;
        let cond_win = uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::Window as i32),
            None,
        )?;
        let mut tried_deep = false;
        loop {
            // Fast path: top-level windows (children của desktop root).
            if let Ok(list) = root.find_all(TreeScope::Children, &cond_win) {
                for w in list {
                    if let Ok(name) = w.get_name() {
                        if name.trim().contains(title) {
                            return Ok(Self::new(uia, w));
                        }
                    }
                }
            }
            // Fallback sâu 1 lần khi quá nửa timeout (phòng dialog là descendant).
            if !tried_deep && start.elapsed() >= half {
                tried_deep = true;
                if let Ok(loc) = Self::attach(title) {
                    return Ok(loc);
                }
            }
            if std::time::Instant::now() >= deadline {
                return Err(anyhow!(
                    "Timeout {}s chờ dialog top-level '{}'",
                    timeout.as_secs(),
                    title
                ));
            }
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    pub fn focus_main(&self) -> Result<()> {
        self.form.set_focus()
            .map_err(|e| anyhow!("Không focus được cửa sổ ECUS5: {}", e))?;
        Ok(())
    }

    pub fn native_hwnd(&self) -> Option<isize> {
        self.form.get_native_window_handle().ok().and_then(|h| {
            let v: isize = h.into();
            if v == 0 { None } else { Some(v) }
        })
    }

    /// Patch 37.44: Lấy title của cửa sổ Locator hiện tại.
    /// Dùng cho version detection (parse "Version: 6.0.XXX" từ main window title).
    pub fn window_title(&self) -> String {
        self.form.get_name().unwrap_or_default()
    }

    pub fn invalidate_cache(&self) {
        self.cache.borrow_mut().clear();
    }

    /// Patch 33: TẮT CACHE — luôn gọi finder() để lookup fresh.
    /// Khi pipeline stable, uncomment đoạn cache dưới để bật lại.
    fn cached_or_find<F>(&self, _key: String, finder: F) -> Result<UIElement>
    where F: FnOnce() -> Result<UIElement>
    {
        // ─── CACHE DISABLED (Patch 33 debug mode) ───
        // Khi hoàn chỉnh, uncomment đoạn này để bật lại cache:
        //
        // if let Some(el) = self.cache.borrow().get(&_key).cloned() {
        //     if el.get_bounding_rectangle().is_ok() {
        //         return Ok(el);
        //     }
        // }
        // let el = finder()?;
        // self.cache.borrow_mut().insert(_key, el.clone());
        // Ok(el)

        finder()
    }

    pub fn find_label(&self, name: &str) -> Result<UIElement> {
        self.find_by_name_exact(name)
    }

    pub fn find_by_name_exact(&self, name: &str) -> Result<UIElement> {
        // Patch 37.26: Thử snapshot trước (in-memory, không gọi UIA).
        if self.ensure_snapshot().is_ok() {
            if let Some(snap) = self.snapshot.borrow().as_ref() {
                if let Some((_, _, el)) = snap.named.iter().find(|(n, _, _)| n == name) {
                    return Ok(el.clone());
                }
            }
        }
        // Fallback: query trực tiếp (giữ đúng hành vi cũ nếu snapshot miss/thiếu).
        let cond = self.uia.create_property_condition(
            UIProperty::Name,
            uiautomation::variants::Variant::from(name),
            None,
        )?;
        self.form.find_first(TreeScope::Descendants, &cond)
            .map_err(|e| anyhow!("Không tìm thấy element Name='{}': {}", name, e))
    }

    /// Patch 37.3: Fuzzy label — scan tất cả descendant, trả element đầu tiên có Name chứa `partial`.
    /// Dùng khi VB6 render label kèm asterisk ("Sheet chứa dữ liệu: *"), trailing space,
    /// hoặc khác dấu câu nhẹ so với expected.
    pub fn find_label_contains(&self, partial: &str) -> Result<UIElement> {
        // Patch 37.26: Thử snapshot trước (in-memory).
        if self.ensure_snapshot().is_ok() {
            if let Some(snap) = self.snapshot.borrow().as_ref() {
                if let Some((_, _, el)) = snap.named.iter().find(|(n, _, _)| n.contains(partial)) {
                    return Ok(el.clone());
                }
            }
        }
        // Fallback: quét trực tiếp.
        let cond = self.uia.create_true_condition()?;
        let all = self.form.find_all(TreeScope::Descendants, &cond)
            .map_err(|e| anyhow!("find_all descendants fail: {}", e))?;
        for el in all {
            if let Ok(name) = el.get_name() {
                if name.contains(partial) {
                    return Ok(el);
                }
            }
        }
        Err(anyhow!("Không tìm thấy label nào chứa '{}'", partial))
    }

    /// Patch 37.3: Như find_edit_after_label nhưng match label kiểu CONTAINS (fuzzy).
    pub fn find_edit_after_label_contains(&self, partial: &str, n: usize) -> Result<UIElement> {
        // Patch 37.26: Lấy rect label từ snapshot (cùng khung với edits).
        if self.ensure_snapshot().is_ok() {
            let found = self.snapshot.borrow().as_ref().and_then(|snap| {
                snap.named.iter()
                    .find(|(name, _, _)| name.contains(partial))
                    .map(|(_, r, _)| *r)
            });
            if let Some(lr) = found {
                if let Some(el) = self.find_edit_near_rect_snap(lr, n) {
                    return Ok(el);
                }
            }
        }
        let label = self.find_label_contains(partial)?;
        let lr = get_rect(&label)?;
        self.find_edit_near_rect(lr, n)
    }

    /// Patch 37.6: Tìm Edit đầu tiên LÀ CHILD của pane có Name chính xác bằng `pane_name`.
    /// Dùng cho composed controls như "Sheet chứa dữ liệu:" là Pane chứa Edit + Button.
    /// Theo UIA Inspect: pane 'Sheet chứa dữ liệu:' có children [edit '', button 'Open'].
    pub fn find_edit_in_pane(&self, pane_name: &str) -> Result<UIElement> {
        let pane = self.find_by_name_exact(pane_name)?;
        let cond = self.uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::Edit as i32),
            None,
        )?;
        let edits = pane.find_all(TreeScope::Children, &cond).unwrap_or_default();
        edits.into_iter().next().ok_or_else(||
            anyhow!("Không có Edit child nào trong pane '{}'", pane_name))
    }

    /// Patch 37.6: Variant fuzzy — pane name match CONTAINS.
    pub fn find_edit_in_pane_contains(&self, pane_partial: &str) -> Result<UIElement> {
        let pane = self.find_label_contains(pane_partial)?;
        let cond = self.uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::Edit as i32),
            None,
        )?;
        let edits = pane.find_all(TreeScope::Children, &cond).unwrap_or_default();
        edits.into_iter().next().ok_or_else(||
            anyhow!("Không có Edit child nào trong pane chứa '{}'", pane_partial))
    }

    /// Patch 37.14: Tìm Button child trong pane có Name chính xác.
    /// Dùng cho dropdown button "Open" trong pane "Sheet chứa dữ liệu:".
    pub fn find_button_in_pane(&self, pane_name: &str, btn_name: &str) -> Result<UIElement> {
        let pane = self.find_by_name_exact(pane_name)?;
        let cond_type = self.uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::Button as i32),
            None,
        )?;
        let btns = pane.find_all(TreeScope::Children, &cond_type).unwrap_or_default();
        for b in btns {
            if let Ok(n) = b.get_name() {
                if n == btn_name {
                    return Ok(b);
                }
            }
        }
        Err(anyhow!("Không tìm thấy button '{}' trong pane '{}'", btn_name, pane_name))
    }

    /// Patch 37.14: Tìm Button child trong pane có Name CONTAINS.
    pub fn find_button_in_pane_contains(&self, pane_partial: &str, btn_name: &str) -> Result<UIElement> {
        let pane = self.find_label_contains(pane_partial)?;
        let cond_type = self.uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::Button as i32),
            None,
        )?;
        let btns = pane.find_all(TreeScope::Children, &cond_type).unwrap_or_default();
        for b in btns {
            if let Ok(n) = b.get_name() {
                if n == btn_name {
                    return Ok(b);
                }
            }
        }
        Err(anyhow!("Không tìm thấy button '{}' trong pane chứa '{}'", btn_name, pane_partial))
    }

    /// Patch 37.7: Tìm ToolBar address bar trong File Open dialog.
    /// Theo Accessibility Insights: tool bar có Name = "Address: C:\Users\...\path"
    /// Scan descendants, match ControlType=ToolBar + Name starts_with "Address".
    /// Trả cả element lẫn rect để caller click trực tiếp.
    pub fn find_address_toolbar(&self) -> Result<UIElement> {
        let cond = self.uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::ToolBar as i32),
            None,
        )?;
        let all = self.form.find_all(TreeScope::Descendants, &cond)
            .map_err(|e| anyhow!("find_all toolbars fail: {}", e))?;
        for el in all {
            if let Ok(name) = el.get_name() {
                // VN Windows có thể là "Địa chỉ:" nhưng user's build là EN → "Address:"
                if name.starts_with("Address:") || name.starts_with("Address ")
                    || name.starts_with("Địa chỉ:")
                {
                    return Ok(el);
                }
            }
        }
        Err(anyhow!("Không tìm thấy address toolbar trong dialog"))
    }

    /// Patch 37.6: Tìm Edit có Name chính xác bằng `name`.
    /// Một số field VB6 (như "Hàng đầu chứa dữ liệu:") có Name = label text trên Edit.
    pub fn find_edit_by_name(&self, name: &str) -> Result<UIElement> {
        // Patch 37.29: Thử snapshot trước (edit có Name = name). Dùng danh sách
        // edits (đã lọc ControlType=Edit) để không nhầm sang control khác cùng tên.
        if self.ensure_snapshot().is_ok() {
            if let Some(snap) = self.snapshot.borrow().as_ref() {
                // Đối chiếu named (có name) với edits (đúng type Edit) theo rect.
                if let Some((_, nr, _)) = snap.named.iter().find(|(nm, _, _)| nm == name) {
                    if let Some((_, el)) = snap.edits.iter()
                        .find(|(er, _)| er.x == nr.x && er.y == nr.y) {
                        return Ok(el.clone());
                    }
                }
            }
        }
        let cond_type = self.uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::Edit as i32),
            None,
        )?;
        let cond_name = self.uia.create_property_condition(
            UIProperty::Name,
            uiautomation::variants::Variant::from(name),
            None,
        )?;
        let cond = self.uia.create_and_condition(cond_type, cond_name)?;
        self.form.find_first(TreeScope::Descendants, &cond)
            .map_err(|e| anyhow!("Không tìm thấy Edit Name='{}': {}", name, e))
    }

    /// Patch 37.3: Như find_combobox_sibling_of_label nhưng label match kiểu CONTAINS.
    pub fn find_combobox_sibling_contains(&self, partial: &str, n: usize) -> Result<UIElement> {
        let label = self.find_label_contains(partial)?;
        let walker = self.uia.get_control_view_walker()?;
        let parent = walker.get_parent(&label)
            .map_err(|e| anyhow!("Không lấy được parent pane của label chứa '{}': {}", partial, e))?;
        let cond = self.uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::ComboBox as i32),
            None,
        )?;
        let combos = parent.find_all(TreeScope::Children, &cond).unwrap_or_default();
        combos.into_iter().nth(n).ok_or_else(||
            anyhow!("Không có combobox thứ {} trong pane của label chứa '{}'", n, partial))
    }

    pub fn all_edits(&self) -> Result<Vec<UIElement>> {
        // Patch 37.26: Lấy từ snapshot (đã quét sẵn) thay vì find_all mỗi lần.
        if self.ensure_snapshot().is_ok() {
            if let Some(snap) = self.snapshot.borrow().as_ref() {
                return Ok(snap.edits.iter().map(|(_, el)| el.clone()).collect());
            }
        }
        let cond = self.uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::Edit as i32),
            None,
        )?;
        let list = self.form.find_all(TreeScope::Descendants, &cond)?;
        Ok(list)
    }

    /// Patch 37.63.46: Trả về (Rect, UIElement) pairs từ snapshot cache.
    /// Dùng cho read_so_to_khai + các helper cần filter edits bằng toạ độ mà
    /// KHÔNG muốn gọi get_bounding_rectangle() per element (UIA call ~50ms).
    /// Snapshot rect là tương đối theo khung chụp — đủ chính xác cho filter y/x.
    pub fn edits_with_rects(&self) -> Result<Vec<(Rect, UIElement)>> {
        if self.ensure_snapshot().is_ok() {
            if let Some(snap) = self.snapshot.borrow().as_ref() {
                return Ok(snap.edits.clone());
            }
        }
        // Fallback: query live nếu snapshot build fail
        let cond = self.uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::Edit as i32),
            None,
        )?;
        let list = self.form.find_all(TreeScope::Descendants, &cond)?;
        let mut out = Vec::new();
        for el in list {
            if let Ok(r) = get_rect(&el) {
                out.push((r, el));
            }
        }
        Ok(out)
    }

    /// Patch 37.26: find_edit_near_rect dùng rect đã có sẵn trong snapshot
    /// (không gọi get_rect() cho từng Edit nữa) — khớp TƯƠNG ĐỐI với anchor.
    fn find_edit_near_rect_snap(&self, anchor: Rect, n: usize) -> Option<UIElement> {
        let snap = self.snapshot.borrow();
        let snap = snap.as_ref()?;
        let mut candidates: Vec<(i32, UIElement)> = Vec::new();
        for (r, el) in &snap.edits {
            if (r.center_y() - anchor.center_y()).abs() <= 15 && r.x >= anchor.right() - 5 {
                candidates.push((r.x, el.clone()));
            }
        }
        candidates.sort_by_key(|(x, _)| *x);
        candidates.into_iter().nth(n).map(|(_, e)| e)
    }

    pub fn find_button_by_name(&self, name: &str) -> Result<UIElement> {
        // Patch 37.63.46: Thử snapshot trước — snapshot.named chứa TẤT CẢ element có
        // Name (bao gồm Button). Trước đây UIA find_all TreeScope::Descendants mất ~3.5s
        // cho form lớn (log click_ghi FIND 3511ms). Snapshot match in-memory ~0ms.
        // Nếu snapshot miss (snapshot chưa build hoặc button không có Name trong snapshot
        // — vd stale sau TK Mới), fallback UIA query như cũ.
        if self.ensure_snapshot().is_ok() {
            if let Some(snap) = self.snapshot.borrow().as_ref() {
                for (n, _rect, el) in &snap.named {
                    if n == name {
                        // Verify ControlType = Button (snapshot.named có cả label, edit...)
                        if let Ok(ct) = el.get_control_type() {
                            if (ct as i32) == (ControlType::Button as i32) {
                                return Ok(el.clone());
                            }
                        }
                    }
                }
            }
        }
        // Fallback: UIA query (chậm nhưng chắc chắn)
        let cond_type = self.uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::Button as i32),
            None,
        )?;
        let cond_name = self.uia.create_property_condition(
            UIProperty::Name,
            uiautomation::variants::Variant::from(name),
            None,
        )?;
        let cond = self.uia.create_and_condition(cond_type, cond_name)?;
        self.form.find_first(TreeScope::Descendants, &cond)
            .map_err(|e| anyhow!("Không tìm thấy button '{}': {}", name, e))
    }

    /// Patch 37.48: Tìm button có name CONTAINS `partial` (fuzzy).
    /// Dùng khi exact match fail vì trailing space, ellipsis character (…), v.v.
    /// Scan tất cả Button descendants.
    pub fn find_button_by_name_contains(&self, partial: &str) -> Result<UIElement> {
        let cond_type = self.uia.create_property_condition(
            UIProperty::ControlType,
            uiautomation::variants::Variant::from(ControlType::Button as i32),
            None,
        )?;
        let all = self.form.find_all(TreeScope::Descendants, &cond_type)
            .map_err(|e| anyhow!("find_all buttons fail: {}", e))?;
        for b in all {
            if let Ok(name) = b.get_name() {
                if name.contains(partial) {
                    return Ok(b);
                }
            }
        }
        Err(anyhow!("Không tìm thấy button nào chứa '{}'", partial))
    }

    pub fn find_edit_sibling_of_label(&self, label_name: &str, n: usize) -> Result<UIElement> {
        let key = format!("edit_sib::{}::{}", label_name, n);
        self.cached_or_find(key, || {
            let label = self.find_label(label_name)?;
            let walker = self.uia.get_control_view_walker()?;
            let parent = walker.get_parent(&label)
                .map_err(|e| anyhow!("Không lấy được parent pane của label '{}': {}", label_name, e))?;
            let cond = self.uia.create_property_condition(
                UIProperty::ControlType,
                uiautomation::variants::Variant::from(ControlType::Edit as i32),
                None,
            )?;
            let edits = parent.find_all(TreeScope::Children, &cond).unwrap_or_default();
            edits.into_iter().nth(n).ok_or_else(||
                anyhow!("Không có edit thứ {} trong pane của label '{}'", n, label_name))
        })
    }

    pub fn find_combobox_sibling_of_label(&self, label_name: &str, n: usize) -> Result<UIElement> {
        let key = format!("combo_sib::{}::{}", label_name, n);
        self.cached_or_find(key, || {
            let label = self.find_label(label_name)?;
            let walker = self.uia.get_control_view_walker()?;
            let parent = walker.get_parent(&label)
                .map_err(|e| anyhow!("Không lấy được parent pane của label '{}': {}", label_name, e))?;
            let cond = self.uia.create_property_condition(
                UIProperty::ControlType,
                uiautomation::variants::Variant::from(ControlType::ComboBox as i32),
                None,
            )?;
            let combos = parent.find_all(TreeScope::Children, &cond).unwrap_or_default();
            combos.into_iter().nth(n).ok_or_else(||
                anyhow!("Không có combobox thứ {} trong pane của label '{}'", n, label_name))
        })
    }

    pub fn find_edit_after_label(&self, label_name: &str, n: usize) -> Result<UIElement> {
        // Patch 37.26: Lấy rect label TỪ SNAPSHOT (cùng khung toạ độ với edits) rồi
        // khớp trong snapshot → nhất quán kể cả khi form đã scroll (label + edit
        // dịch cùng delta). Không gọi UIA.
        if self.ensure_snapshot().is_ok() {
            let found = self.snapshot.borrow().as_ref().and_then(|snap| {
                snap.named.iter()
                    .find(|(name, _, _)| name == label_name)
                    .map(|(_, r, _)| *r)
            });
            if let Some(lr) = found {
                if let Some(el) = self.find_edit_near_rect_snap(lr, n) {
                    return Ok(el);
                }
            }
        }
        // Fallback: query trực tiếp như cũ.
        let label = self.find_label(label_name)?;
        let lr = get_rect(&label)?;
        self.find_edit_near_rect(lr, n)
    }

    pub fn find_edit_near_rect(&self, anchor: Rect, n: usize) -> Result<UIElement> {
        // Patch 37.26: Ưu tiên snapshot (rect có sẵn, không gọi UIA từng ô).
        if self.ensure_snapshot().is_ok() {
            if let Some(el) = self.find_edit_near_rect_snap(anchor, n) {
                return Ok(el);
            }
        }
        // Fallback: query từng ô như cũ.
        let edits = self.all_edits()?;
        let mut candidates: Vec<(i32, UIElement)> = Vec::new();
        for e in edits {
            if let Ok(r) = get_rect(&e) {
                if (r.center_y() - anchor.center_y()).abs() <= 15
                    && r.x >= anchor.right() - 5
                {
                    candidates.push((r.x, e));
                }
            }
        }
        candidates.sort_by_key(|(x, _)| *x);
        candidates.into_iter().nth(n).map(|(_, e)| e).ok_or_else(||
            anyhow!("Không tìm thấy edit thứ {} bên phải rect {:?}", n, anchor))
    }

    /// Patch 37.43: Tìm edit BÊN DƯỚI label (hoặc below-right).
    /// Dùng cho layout table-header: label nằm trên hàng header, edit nằm trong các
    /// hàng của bảng bên dưới. VD IDA form "Số vận đơn:" là label section, edit
    /// dòng 1 của bảng Vận đơn nằm bên dưới-phải.
    ///
    /// Thứ tự ứng viên: y tăng dần (dòng trên trước), rồi x tăng dần.
    /// Chấp nhận edit có:
    ///   - r.y >= anchor.bottom - 5 (dưới label)
    ///   - r.right > anchor.left - 5 (không hoàn toàn bên trái)
    pub fn find_edit_below_label(&self, label_name: &str, n: usize) -> Result<UIElement> {
        // Lấy rect label từ snapshot
        let anchor = if self.ensure_snapshot().is_ok() {
            self.snapshot.borrow().as_ref().and_then(|snap| {
                snap.named.iter()
                    .find(|(name, _, _)| name == label_name)
                    .map(|(_, r, _)| *r)
            })
        } else { None };
        let anchor = match anchor {
            Some(r) => r,
            None => {
                let label = self.find_label(label_name)?;
                get_rect(&label)?
            }
        };

        // Tìm trong snapshot trước
        if self.ensure_snapshot().is_ok() {
            let snap = self.snapshot.borrow();
            if let Some(snap) = snap.as_ref() {
                let mut candidates: Vec<(i32, i32, UIElement)> = snap.edits.iter()
                    .filter(|(r, _)|
                        r.y >= anchor.bottom() - 5
                        && r.right() > anchor.x - 5
                    )
                    .map(|(r, el)| (r.y, r.x, el.clone()))
                    .collect();
                candidates.sort_by_key(|(y, x, _)| (*y, *x));
                if let Some((_, _, el)) = candidates.into_iter().nth(n) {
                    return Ok(el);
                }
            }
        }

        // Fallback: query live
        let edits = self.all_edits()?;
        let mut candidates: Vec<(i32, i32, UIElement)> = Vec::new();
        for e in edits {
            if let Ok(r) = get_rect(&e) {
                if r.y >= anchor.bottom() - 5 && r.right() > anchor.x - 5 {
                    candidates.push((r.y, r.x, e));
                }
            }
        }
        candidates.sort_by_key(|(y, x, _)| (*y, *x));
        candidates.into_iter().nth(n).map(|(_, _, e)| e).ok_or_else(||
            anyhow!("Không tìm thấy edit thứ {} bên dưới label '{}' (rect {:?})",
                n, label_name, anchor))
    }

    pub fn find_edit_in_section(
        &self,
        section_label: &str,
        field_label: &str,
        n: usize,
    ) -> Result<UIElement> {
        // Patch 37.26: Làm TRỌN VẸN trong snapshot (section-y, field label, edit
        // đều cùng 1 khung toạ độ) → nhất quán + không gọi UIA.
        if self.ensure_snapshot().is_ok() {
            let res = {
                let snap_ref = self.snapshot.borrow();
                snap_ref.as_ref().and_then(|snap| {
                    let sr_y = snap.named.iter()
                        .find(|(nm, _, _)| nm == section_label).map(|(_, r, _)| r.y)?;
                    let section_bottom = self.next_section_y_snap(snap, sr_y)
                        .unwrap_or(sr_y + 1500);
                    let lr = snap.named.iter()
                        .filter(|(nm, _, _)| nm == field_label)
                        .map(|(_, r, _)| *r)
                        .find(|r| r.y > sr_y && r.y < section_bottom)?;
                    let mut cands: Vec<(i32, UIElement)> = snap.edits.iter()
                        .filter(|(r, _)| (r.center_y() - lr.center_y()).abs() <= 15
                            && r.x >= lr.right() - 5)
                        .map(|(r, el)| (r.x, el.clone()))
                        .collect();
                    cands.sort_by_key(|(x, _)| *x);
                    cands.into_iter().nth(n).map(|(_, e)| e)
                })
            };
            if let Some(el) = res {
                return Ok(el);
            }
        }
        // Fallback: query trực tiếp như cũ.
        let section = self.find_label(section_label)?;
        let sr = get_rect(&section)?;
        let section_bottom = self.find_next_section_y(sr.y).unwrap_or(sr.y + 1500);
        let labels = self.all_labels_by_name(field_label)?;
        let label = labels.into_iter()
            .find(|l| get_rect(l).map(|r| r.y > sr.y && r.y < section_bottom).unwrap_or(false))
            .ok_or_else(|| anyhow!("Không tìm thấy label '{}' trong section '{}'",
                field_label, section_label))?;
        let lr = get_rect(&label)?;
        self.find_edit_near_rect(lr, n)
    }

    /// Patch 37.26: find_next_section_y nhưng chạy trên snapshot (không gọi UIA).
    fn next_section_y_snap(&self, snap: &FormSnapshot, above_y: i32) -> Option<i32> {
        let sections = [
            "Đơn vị xuất nhập khẩu", "Vận đơn", "Chứng từ giấy phép",
            "Thông tin hóa đơn", "Thuế và bảo lãnh", "Thông tin đính kèm",
            "Thông tin vận chuyển", "Thông tin khác", "Thông tin hợp đồng",
        ];
        let mut best: Option<i32> = None;
        for (nm, r, _) in &snap.named {
            if sections.contains(&nm.as_str()) && r.y > above_y + 20 {
                best = Some(best.map_or(r.y, |b| b.min(r.y)));
            }
        }
        best
    }

    fn find_next_section_y(&self, above_y: i32) -> Option<i32> {
        let sections = [
            "Đơn vị xuất nhập khẩu", "Vận đơn", "Chứng từ giấy phép",
            "Thông tin hóa đơn", "Thuế và bảo lãnh", "Thông tin đính kèm",
            "Thông tin vận chuyển", "Thông tin khác", "Thông tin hợp đồng",
        ];
        let mut best: Option<i32> = None;
        for s in sections {
            if let Ok(labels) = self.all_labels_by_name(s) {
                for l in labels {
                    if let Ok(r) = get_rect(&l) {
                        if r.y > above_y + 20 {
                            best = Some(best.map_or(r.y, |b| b.min(r.y)));
                        }
                    }
                }
            }
        }
        best
    }

    fn all_labels_by_name(&self, name: &str) -> Result<Vec<UIElement>> {
        // Patch 37.26: Lấy từ snapshot nếu có.
        if self.ensure_snapshot().is_ok() {
            if let Some(snap) = self.snapshot.borrow().as_ref() {
                return Ok(snap.named.iter()
                    .filter(|(nm, _, _)| nm == name)
                    .map(|(_, _, el)| el.clone())
                    .collect());
            }
        }
        let cond_name = self.uia.create_property_condition(
            UIProperty::Name,
            uiautomation::variants::Variant::from(name),
            None,
        )?;
        let list = self.form.find_all(TreeScope::Descendants, &cond_name)?;
        Ok(list)
    }

    pub fn get_value(el: &UIElement) -> Result<String> {
        if let Ok(p) = el.get_pattern::<uiautomation::patterns::UIValuePattern>() {
            return Ok(p.get_value().unwrap_or_default());
        }
        Ok(String::new())
    }

    pub fn set_value(el: &UIElement, value: &str) -> Result<()> {
        if let Ok(p) = el.get_pattern::<uiautomation::patterns::UIValuePattern>() {
            p.set_value(value)?;
            return Ok(());
        }
        Err(anyhow!("Element không support ValuePattern"))
    }

    pub fn set_value_robust(el: &UIElement, value: &str) -> Result<()> {

        el.set_focus().ok();
        std::thread::sleep(Duration::from_millis(50));

        let vp_ok = if let Ok(p) = el.get_pattern::<uiautomation::patterns::UIValuePattern>() {
            p.set_value(value).is_ok()
        } else {
            false
        };

        if vp_ok {
            std::thread::sleep(Duration::from_millis(80));
            if let Ok(p) = el.get_pattern::<uiautomation::patterns::UIValuePattern>() {
                if let Ok(actual) = p.get_value() {
                    let a = actual.trim();
                    let v = value.trim();
                    if !a.is_empty() && (a == v || a.starts_with(v) || v.starts_with(a)) {
                        return Ok(());
                    }
                }
            }
        }

        el.set_focus().ok();
        std::thread::sleep(Duration::from_millis(80));
        kbd::select_all();
        std::thread::sleep(Duration::from_millis(30));
        kbd::press_delete();
        std::thread::sleep(Duration::from_millis(30));
        kbd::type_text(value);
        std::thread::sleep(Duration::from_millis(80));

        Ok(())
    }

    pub fn invoke(el: &UIElement) -> Result<()> {
        if let Ok(p) = el.get_pattern::<uiautomation::patterns::UIInvokePattern>() {
            p.invoke()?;
            return Ok(());
        }
        el.set_focus()?;
        Ok(())
    }

    pub fn set_focus(el: &UIElement) -> Result<()> {
        el.set_focus()?;
        Ok(())
    }
}

mod kbd {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT,
        KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, VIRTUAL_KEY,
    };
    const VK_CONTROL: u16 = 0x11;
    const VK_A: u16 = 0x41;
    const VK_DELETE: u16 = 0x2E;

    fn mk(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
        INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk), wScan: scan,
                dwFlags: flags,
                time: 0, dwExtraInfo: 0,
            }},
        }
    }

    pub fn select_all() {
        let inputs = [
            mk(VK_CONTROL, 0, KEYBD_EVENT_FLAGS(0)),
            mk(VK_A, 0, KEYBD_EVENT_FLAGS(0)),
            mk(VK_A, 0, KEYEVENTF_KEYUP),
            mk(VK_CONTROL, 0, KEYEVENTF_KEYUP),
        ];
        unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32); }
    }

    pub fn press_delete() {
        let inputs = [
            mk(VK_DELETE, 0, KEYBD_EVENT_FLAGS(0)),
            mk(VK_DELETE, 0, KEYEVENTF_KEYUP),
        ];
        unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32); }
    }

    pub fn type_text(text: &str) {
        for ch in text.chars() {
            type_unicode_char(ch);
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
    }

    fn type_unicode_char(ch: char) {
        let mut utf16 = [0u16; 2];
        let encoded = ch.encode_utf16(&mut utf16);
        let mut inputs: Vec<INPUT> = Vec::with_capacity(encoded.len() * 2);
        for &code in encoded.iter() {
            inputs.push(mk(0, code, KEYEVENTF_UNICODE));
            inputs.push(mk(0, code, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
        }
        unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32); }
    }
}

fn find_child_window_contains(
    uia: &UIAutomation,
    parent: &UIElement,
    partial: &str,
) -> Option<UIElement> {
    let all = parent.find_all(TreeScope::Children, &uia.create_true_condition().ok()?).ok()?;
    for el in all {
        if let Ok(name) = el.get_name() {
            if name.contains(partial) {
                return Some(el);
            }
        }
    }
    None
}

fn find_descendant_window_contains(
    uia: &UIAutomation,
    parent: &UIElement,
    partial: &str,
) -> Option<UIElement> {
    let cond_type = uia.create_property_condition(
        UIProperty::ControlType,
        uiautomation::variants::Variant::from(ControlType::Window as i32),
        None,
    ).ok()?;
    let all = parent.find_all(TreeScope::Descendants, &cond_type).ok()?;
    for el in all {
        if let Ok(name) = el.get_name() {
            if name.contains(partial) {
                return Some(el);
            }
        }
    }
    None
}
