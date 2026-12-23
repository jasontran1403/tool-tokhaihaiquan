//! System monitor: lấy RAM/CPU/Disk/Network của chính process + tổng máy.

use std::time::Instant;
use sysinfo::{Networks, Pid, ProcessRefreshKind, System};

/// Kiểm tra process ECUS5-VNACCS có đang chạy trên máy không.
///
/// Bắt đúng tên file exe (chứa "ECUS5", case-insensitive). Dùng để pre-flight
/// check trước khi bật Auto mode hoặc "Xử lý đã chọn" với skip_ecus=false —
/// nếu ECUS5 chưa mở thì popup lỗi sớm, tránh pipeline chạy rồi mới fail
/// ở bước attach cửa sổ.
///
/// Trả về false trên Linux / Mac (sysinfo chạy được nhưng không có ECUS5 ở đó).
pub fn is_ecus5_running() -> bool {
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessRefreshKind::new());
    for (_pid, p) in sys.processes() {
        // sysinfo 0.30: name() → &str (không kèm path), e.g. "ECUS5VNACCS.exe"
        if p.name().to_ascii_uppercase().contains("ECUS5") {
            return true;
        }
    }
    false
}

/// Trạng thái cửa sổ ECUS5 (chi tiết hơn is_ecus5_running):
///   - NotRunning: không có process ECUS5
///   - Minimized: process có + cửa sổ bị minimize → KHÔNG cho auto chạy (user phải restore)
///   - Visible: cửa sổ đang hiện bình thường (dù không foreground)
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EcusWindowState {
    NotRunning,
    Minimized,
    Visible,
}

#[cfg(windows)]
pub fn check_ecus5_window_state() -> EcusWindowState {
    use std::sync::atomic::{AtomicI32, Ordering};
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE, FALSE, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, IsIconic, IsWindowVisible,
        SendMessageTimeoutW, WM_GETTEXT, WM_GETTEXTLENGTH, SMTO_ABORTIFHUNG, SMTO_BLOCK,
    };

    if !is_ecus5_running() {
        return EcusWindowState::NotRunning;
    }

    // STATE: 0=NotFound, 1=Minimized, 2=Visible
    static STATE: AtomicI32 = AtomicI32::new(0);
    STATE.store(0, Ordering::SeqCst);

    // Patch 37.8: Dùng SendMessageTimeoutW thay vì GetWindowText*W trực tiếp.
    // GetWindowTextW gửi WM_GETTEXT sync + chờ response vô thời hạn → nếu 1 window
    // nào đó đang stuck/not responding, EnumWindows callback hit nó và BLOCK UI
    // thread vô thời hạn. SendMessageTimeoutW với SMTO_ABORTIFHUNG + 200ms timeout
    // skip window đang hang, không block.
    unsafe extern "system" fn callback(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        // Lấy length trước (timeout 200ms, skip nếu hang)
        let mut len_result: usize = 0;
        let len_ok = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETTEXTLENGTH,
                WPARAM(0),
                LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                200,
                Some(&mut len_result as *mut usize),
            )
        };
        if len_ok.0 == 0 || len_result == 0 { return TRUE; }
        let cap = (len_result + 1).min(512);
        let mut buf = vec![0u16; cap];
        let mut read_result: usize = 0;
        let read_ok = unsafe {
            SendMessageTimeoutW(
                hwnd,
                WM_GETTEXT,
                WPARAM(cap),
                LPARAM(buf.as_mut_ptr() as isize),
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                200,
                Some(&mut read_result as *mut usize),
            )
        };
        if read_ok.0 == 0 { return TRUE; }
        // read_result = số ký tự (không tính null)
        let n = read_result.min(cap).saturating_sub(0);
        let title = String::from_utf16_lossy(&buf[..n]);
        if title.contains("ECUS5") {
            let state = unsafe {
                if IsIconic(hwnd).as_bool() { 1 }
                else if IsWindowVisible(hwnd).as_bool() { 2 }
                else { 1 }
            };
            STATE.store(state, Ordering::SeqCst);
            return FALSE;
        }
        TRUE
    }
    unsafe { let _ = EnumWindows(Some(callback), LPARAM(0)); }

    match STATE.load(Ordering::SeqCst) {
        1 => EcusWindowState::Minimized,
        2 => EcusWindowState::Visible,
        _ => EcusWindowState::NotRunning,
    }
}

#[cfg(not(windows))]
pub fn check_ecus5_window_state() -> EcusWindowState {
    if is_ecus5_running() { EcusWindowState::Visible } else { EcusWindowState::NotRunning }
}

/// Kiểm tra xem form tờ khai (EDA/IDA) có đang mở hay không.
/// Dùng cho pre-flight check khi chạy từ step (không phải Full).
/// Trả true nếu tìm thấy window có title chứa "Tờ khai xuất khẩu" hoặc "Tờ khai nhập khẩu".
#[cfg(windows)]
pub fn is_ecus5_form_open() -> bool {
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, TRUE, FALSE, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, IsWindowVisible,
        SendMessageTimeoutW, WM_GETTEXT, WM_GETTEXTLENGTH, SMTO_ABORTIFHUNG, SMTO_BLOCK,
    };

    static FOUND: AtomicBool = AtomicBool::new(false);
    FOUND.store(false, Ordering::SeqCst);

    unsafe extern "system" fn callback(hwnd: HWND, _lparam: LPARAM) -> BOOL {
        if !unsafe { IsWindowVisible(hwnd).as_bool() } { return TRUE; }
        let mut len_result: usize = 0;
        let len_ok = unsafe {
            SendMessageTimeoutW(
                hwnd, WM_GETTEXTLENGTH, WPARAM(0), LPARAM(0),
                SMTO_ABORTIFHUNG | SMTO_BLOCK, 200,
                Some(&mut len_result as *mut usize),
            )
        };
        if len_ok.0 == 0 || len_result == 0 { return TRUE; }
        let cap = (len_result + 1).min(512);
        let mut buf = vec![0u16; cap];
        let mut read_result: usize = 0;
        let read_ok = unsafe {
            SendMessageTimeoutW(
                hwnd, WM_GETTEXT, WPARAM(cap),
                LPARAM(buf.as_mut_ptr() as isize),
                SMTO_ABORTIFHUNG | SMTO_BLOCK, 200,
                Some(&mut read_result as *mut usize),
            )
        };
        if read_ok.0 == 0 { return TRUE; }
        let n = read_result.min(cap);
        let title = String::from_utf16_lossy(&buf[..n]);
        // Kiểm tra cả 2 loại form
        if title.contains("Tờ khai xuất khẩu") || title.contains("Tờ khai nhập khẩu") {
            FOUND.store(true, Ordering::SeqCst);
            return FALSE; // dừng enumerate
        }
        TRUE
    }
    unsafe { let _ = EnumWindows(Some(callback), LPARAM(0)); }
    FOUND.load(Ordering::SeqCst)
}

#[cfg(not(windows))]
pub fn is_ecus5_form_open() -> bool { false }

pub struct SysMon {
    sys: System,
    nets: Networks,
    pid: Pid,
    last_refresh: Instant,
    last_net_rx: u64,
    last_net_tx: u64,
    last_net_time: Instant,

    pub snapshot: SysSnapshot,
}

#[derive(Debug, Clone, Default)]
pub struct SysSnapshot {
    pub proc_mem_mb: f32,       // RAM app này đang chiếm (MB)
    pub proc_cpu: f32,          // CPU app này đang dùng (%)
    pub total_mem_mb: f32,      // Tổng RAM máy (MB)
    pub used_mem_mb: f32,       // RAM đang dùng toàn hệ thống (MB)
    pub cpu_global: f32,        // CPU toàn hệ thống (%)
    pub disk_free_gb: f32,      // Dung lượng trống ổ chứa exe (GB)
    pub disk_total_gb: f32,     // Tổng dung lượng ổ chứa exe (GB)
    pub net_rx_kbps: f32,       // Tốc độ nhận (KB/s)
    pub net_tx_kbps: f32,       // Tốc độ gửi (KB/s)
}

impl SysMon {
    pub fn new() -> Self {
        let mut sys = System::new();
        sys.refresh_memory();
        sys.refresh_cpu();
        sys.refresh_processes_specifics(ProcessRefreshKind::everything());

        let nets = Networks::new_with_refreshed_list();

        let pid = Pid::from_u32(std::process::id());

        Self {
            sys,
            nets,
            pid,
            last_refresh: Instant::now(),
            last_net_rx: 0,
            last_net_tx: 0,
            last_net_time: Instant::now(),
            snapshot: SysSnapshot::default(),
        }
    }

    /// Gọi mỗi ~1s từ UI thread (đừng gọi quá thường vì sysinfo khá nặng).
    pub fn refresh(&mut self) {
        // Giới hạn tần suất: không refresh trong vòng 800ms gần nhất
        if self.last_refresh.elapsed().as_millis() < 800 {
            return;
        }
        self.last_refresh = Instant::now();

        self.sys.refresh_memory();
        self.sys.refresh_cpu();
        self.sys
            .refresh_processes_specifics(ProcessRefreshKind::everything());

        let total_mem_mb = (self.sys.total_memory() / 1024 / 1024) as f32;
        let used_mem_mb = (self.sys.used_memory() / 1024 / 1024) as f32;
        let cpu_global = self.sys.global_cpu_info().cpu_usage();

        // Patch 37.2: sysinfo 0.30 trả process.cpu_usage() = % mỗi CORE
        // (max = 100 × số core). global_cpu_info() đã trung bình trên tất cả core
        // (max = 100). Chia proc_cpu cho n_cores để 2 số này so sánh được, user
        // không còn thấy "tool 25% > máy 18%" nữa.
        let n_cores = self.sys.cpus().len().max(1) as f32;
        let (proc_mem_mb, proc_cpu) = if let Some(p) = self.sys.process(self.pid) {
            ((p.memory() / 1024 / 1024) as f32, p.cpu_usage() / n_cores)
        } else {
            (0.0, 0.0)
        };

        // Disk: tìm ổ chứa exe
        let (disk_free_gb, disk_total_gb) = disk_of_exe();

        // Network: tính tốc độ từ delta bytes / delta time
        self.nets.refresh();
        let mut rx: u64 = 0;
        let mut tx: u64 = 0;
        for (_name, data) in &self.nets {
            rx += data.total_received();
            tx += data.total_transmitted();
        }
        let dt = self.last_net_time.elapsed().as_secs_f32().max(0.001);
        let net_rx_kbps = (rx.saturating_sub(self.last_net_rx)) as f32 / dt / 1024.0;
        let net_tx_kbps = (tx.saturating_sub(self.last_net_tx)) as f32 / dt / 1024.0;
        self.last_net_rx = rx;
        self.last_net_tx = tx;
        self.last_net_time = Instant::now();

        self.snapshot = SysSnapshot {
            proc_mem_mb,
            proc_cpu,
            total_mem_mb,
            used_mem_mb,
            cpu_global,
            disk_free_gb,
            disk_total_gb,
            net_rx_kbps,
            net_tx_kbps,
        };
    }
}

fn disk_of_exe() -> (f32, f32) {
    use sysinfo::Disks;
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return (0.0, 0.0),
    };
    let disks = Disks::new_with_refreshed_list();
    // Tìm disk có mount_point là prefix của exe path
    let exe_str = exe.to_string_lossy();
    let mut best: Option<(f32, f32, usize)> = None;
    for d in &disks {
        let mp = d.mount_point().to_string_lossy();
        if exe_str.starts_with(mp.as_ref()) {
            let free = d.available_space() as f32 / 1024.0 / 1024.0 / 1024.0;
            let total = d.total_space() as f32 / 1024.0 / 1024.0 / 1024.0;
            let mp_len = mp.len();
            if best.map_or(true, |(_, _, l)| mp_len > l) {
                best = Some((free, total, mp_len));
            }
        }
    }
    best.map(|(f, t, _)| (f, t)).unwrap_or((0.0, 0.0))
}

/// Format speed KB/s thành chuỗi dễ đọc (KB/s hoặc MB/s)
pub fn fmt_speed(kbps: f32) -> String {
    if kbps >= 1024.0 {
        format!("{:.1} MB/s", kbps / 1024.0)
    } else {
        format!("{:.0} KB/s", kbps)
    }
}
