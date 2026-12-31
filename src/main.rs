// Ẩn console đen khi build release trên Windows.
// BỎ dòng này nếu muốn thấy log/panic trong console.
#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]
#![allow(dead_code)]

mod api_client;
mod app;
mod app_user;   // Patch 37.63: UI cho role USER
mod app_worker; // Patch 37.63: UI cho role WORKER
mod auth;
mod auth_screens;
mod automation;
mod config; // Phase #12: cấu hình cục bộ WORKER (folder export tờ khai)
mod db;
mod folder_scanner;
mod hotkeys;
mod master_modal; // HANDOFF v5 (M1): modal Quản lý Master Data
mod models;
mod overlay;
mod sysmon;
mod worker;
mod ws_client;

use eframe::egui;

fn main() {
    // Logging
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    // Panic hook: ghi panic ra file để debug được kể cả khi console bị ẩn
    install_panic_hook();

    // ===== SINGLE INSTANCE: chỉ cho phép 1 process duy nhất =====
    #[cfg(windows)]
    {
        let _guard = match single_instance::acquire() {
            Some(g) => g,
            None => {
                // Đã có instance đang chạy → focus cửa sổ cũ rồi thoát
                single_instance::focus_existing_window();
                return;
            }
        };
        // _guard giữ Mutex handle → khi app thoát, Mutex tự release
        run_app();
    }
    #[cfg(not(windows))]
    {
        run_app();
    }
}

fn run_app() {

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Tool nhập Tờ khai Hải quan")
        .with_inner_size([1280.0, 780.0])
        .with_min_inner_size([960.0, 560.0])
        .with_maximized(true); // Mở full-screen mặc định

    // Patch 37.20: Set icon cửa sổ (title bar + taskbar lúc app đang chạy).
    // Icon exe (File Explorer / shortcut) do build.rs nhúng từ assets/icon.ico.
    if let Some(icon) = load_app_icon() {
        viewport = viewport.with_icon(icon);
    }

    // ===== THỬ WGPU TRƯỚC (DX12/DX11/Vulkan - tương thích rộng) =====
    tracing::info!("Thử khởi động với renderer WGPU...");
    let wgpu_err: String = match try_run_with(eframe::Renderer::Wgpu, viewport.clone()) {
        Ok(_) => return, // app chạy và đã đóng bình thường
        Err(e) => format!("{e}"),
    };

    tracing::warn!("WGPU fail: {wgpu_err}. Fallback sang GLOW (OpenGL)...");
    write_log(&format!("WGPU fail: {wgpu_err}. Thử GLOW..."));

    // ===== FALLBACK SANG GLOW (OpenGL) =====
    let glow_err: String = match try_run_with(eframe::Renderer::Glow, viewport.clone()) {
        Ok(_) => return,
        Err(e) => format!("{e}"),
    };

    tracing::error!("GLOW cũng fail: {glow_err}");
    write_log(&format!("GLOW cũng fail: {glow_err}"));

    show_error_dialog(&format!(
        "App không khởi động được trên máy này.\n\n\
         Cả WGPU (DirectX/Vulkan) và GLOW (OpenGL) đều fail.\n\
         Thường do driver GPU quá cũ hoặc đang chạy qua Remote Desktop.\n\n\
         Lỗi WGPU: {}\n\
         Lỗi GLOW: {}\n\n\
         Chi tiết lưu tại: tokhai_tool.log (cùng thư mục exe)",
        truncate(&wgpu_err, 300),
        truncate(&glow_err, 300),
    ));
    std::process::exit(1);
}

/// Patch 37.63.1: Load icon ở RUNTIME (fs::read) thay vì compile-time (include_bytes!).
///
/// Lý do: cross-platform build (vd macOS) không có `assets/icon.ico` → include_bytes!
/// fail build. Runtime load: tool dùng icon nếu file tồn tại cạnh exe hoặc trong
/// assets/, nếu không có thì bỏ qua (icon không bắt buộc).
///
/// Thứ tự tìm:
///   1. <exe-dir>/icon.ico          (deploy mode: đặt icon cùng exe)
///   2. <exe-dir>/assets/icon.ico   (deploy mode: subfolder assets/)
///   3. assets/icon.ico             (dev mode: `cargo run` từ project root)
fn load_app_icon() -> Option<egui::IconData> {
    let mut candidates: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("icon.ico"));
            candidates.push(dir.join("assets").join("icon.ico"));
        }
    }
    candidates.push(std::path::PathBuf::from("assets/icon.ico"));

    for path in candidates {
        if !path.exists() { continue; }
        match std::fs::read(&path) {
            Ok(bytes) => match image::load_from_memory(&bytes) {
                Ok(img) => {
                    let rgba = img.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    tracing::info!("App icon loaded from: {:?}", path);
                    return Some(egui::IconData { rgba: rgba.into_raw(), width: w, height: h });
                }
                Err(e) => tracing::warn!("Không decode được {:?}: {}", path, e),
            },
            Err(e) => tracing::warn!("Không đọc được {:?}: {}", path, e),
        }
    }
    tracing::info!("Không tìm thấy icon — tool chạy không icon (không bắt buộc)");
    None
}

fn try_run_with(
    renderer: eframe::Renderer,
    viewport: egui::ViewportBuilder,
) -> Result<(), eframe::Error> {
    let options = eframe::NativeOptions {
        viewport,
        renderer,
        ..Default::default()
    };
    eframe::run_native(
        "Tool nhập Tờ khai Hải quan",
        options,
        Box::new(|cc| Ok(Box::new(app::ToKhaiApp::new(cc)))),
    )
}

fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        let msg = format!(
            "PANIC: {info}\nLocation: {:?}",
            info.location().map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        );
        eprintln!("{msg}");
        write_log(&msg);
    }));
}

fn write_log(msg: &str) {
    let path = log_path();
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        use std::io::Write;
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
        let _ = writeln!(f, "[{ts}] {msg}");
    }
}

fn log_path() -> std::path::PathBuf {
    let exe = std::env::current_exe().ok();
    let dir = exe
        .as_ref()
        .and_then(|p| p.parent())
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir());
    dir.join("tokhai_tool.log")
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}...", &s[..max])
    }
}

#[cfg(windows)]
fn show_error_dialog(msg: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK,
    };
    let wide: Vec<u16> = msg.encode_utf16().chain(std::iter::once(0)).collect();
    let title: Vec<u16> = "Tool Tờ Khai HQ - Lỗi khởi động"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(wide.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(not(windows))]
fn show_error_dialog(msg: &str) {
    eprintln!("ERROR: {msg}");
}

// ===== SINGLE INSTANCE MODULE =====
// Dùng Named Mutex (Win32) để đảm bảo chỉ có 1 process chạy.
// Nếu đã có instance → tìm cửa sổ cũ bằng window title, focus lên.
#[cfg(windows)]
mod single_instance {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, BOOL, CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::{CreateMutexW, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowTextW, IsWindowVisible, ShowWindow,
        SetForegroundWindow, SW_RESTORE, SW_SHOW, IsIconic,
        GetForegroundWindow, GetWindowThreadProcessId, BringWindowToTop, SetWindowPos,
        HWND_TOPMOST, HWND_NOTOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_NOACTIVATE,
    };

    // Patch 37.24: Khai báo AttachThreadInput TRỰC TIẾP từ user32.dll.
    // Crate `windows` 0.56 đặt hàm này ở module không cố định giữa các bản (lúc ở
    // KeyboardAndMouse, lúc không export) → import qua crate hay lỗi. Khai báo FFI
    // thủ công + #[link(user32)] thế này chắc chắn compile & link, không phụ thuộc
    // layout của crate windows.
    #[link(name = "user32")]
    extern "system" {
        fn AttachThreadInput(idattach: u32, idattachto: u32, fattach: i32) -> i32;
    }

    const MUTEX_NAME: &str = "Global\\ToKhaiTool_SingleInstance_Mutex";
    const WINDOW_TITLE: &str = "Tool nhập Tờ khai Hải quan";

    /// RAII guard: giữ Mutex handle, drop = release
    pub struct MutexGuard {
        handle: HANDLE,
    }

    impl Drop for MutexGuard {
        fn drop(&mut self) {
            unsafe { let _ = CloseHandle(self.handle); }
        }
    }

    /// Thử acquire Mutex. Trả None nếu đã có instance khác giữ.
    pub fn acquire() -> Option<MutexGuard> {
        let name: Vec<u16> = MUTEX_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let handle = CreateMutexW(None, true, PCWSTR(name.as_ptr()));
            match handle {
                Ok(h) => {
                    if GetLastError() == ERROR_ALREADY_EXISTS {
                        // Mutex đã tồn tại → instance khác đang chạy
                        let _ = CloseHandle(h);
                        None
                    } else {
                        Some(MutexGuard { handle: h })
                    }
                }
                Err(_) => None, // Lỗi tạo mutex → cho chạy bình thường
            }
        }
    }

    /// Tìm cửa sổ có title chứa WINDOW_TITLE → restore nếu minimize → focus.
    pub fn focus_existing_window() {
        use std::sync::atomic::{AtomicIsize, Ordering};
        static FOUND: AtomicIsize = AtomicIsize::new(0);
        FOUND.store(0, Ordering::SeqCst);

        unsafe extern "system" fn enum_cb(hwnd: HWND, _: LPARAM) -> BOOL {
            if !IsWindowVisible(hwnd).as_bool() {
                return BOOL(1); // tiếp tục
            }
            let mut buf = [0u16; 256];
            let len = GetWindowTextW(hwnd, &mut buf);
            if len > 0 {
                let title = String::from_utf16_lossy(&buf[..len as usize]);
                if title.contains(WINDOW_TITLE) {
                    FOUND.store(hwnd.0 as isize, Ordering::SeqCst);
                    return BOOL(0); // dừng
                }
            }
            BOOL(1)
        }

        unsafe {
            let _ = EnumWindows(Some(enum_cb), LPARAM(0));
            let val = FOUND.load(Ordering::SeqCst);
            if val != 0 {
                force_foreground(HWND(val));
            }
        }
    }

    /// Patch 37.21: Đưa cửa sổ lên foreground một cách "chắc ăn".
    ///
    /// `SetForegroundWindow` gọi đơn lẻ thường bị Windows chặn (foreground lock)
    /// khi process gọi không phải foreground hiện tại → cửa sổ chỉ nhấp nháy ở
    /// taskbar chứ không nổi lên. Cách chuẩn để vượt qua:
    ///   1. Restore nếu đang minimize (SW_RESTORE), ngược lại SW_SHOW.
    ///   2. AttachThreadInput: "mượn" input queue của thread foreground hiện tại
    ///      → Windows cho phép đổi foreground.
    ///   3. Toggle TopMost (SWP_NOACTIVATE) + BringWindowToTop để ép Z-order lên
    ///      trên các cửa sổ khác, rồi SetForegroundWindow.
    ///   4. Gỡ AttachThreadInput.
    unsafe fn force_foreground(hwnd: HWND) {
        // 1. Restore / show
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        // 2. Attach input queue của thread foreground vào thread hiện tại
        let cur = GetCurrentThreadId();
        let fg = GetForegroundWindow();
        let fg_thread = GetWindowThreadProcessId(fg, None);
        let attached = fg_thread != 0 && fg_thread != cur;
        if attached {
            AttachThreadInput(cur, fg_thread, 1);
        }

        // 3. Ép Z-order lên top rồi set foreground
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, flags);
        let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, flags);
        let _ = BringWindowToTop(hwnd);
        let _ = SetForegroundWindow(hwnd);

        // 4. Gỡ attach
        if attached {
            AttachThreadInput(cur, fg_thread, 0);
        }
    }
}
