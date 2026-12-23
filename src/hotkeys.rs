//! Global hotkey registration.
//! Dùng Ctrl+Alt+F6..F8 để tránh đụng với phím tắt Windows mặc định.

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyAction {
    Start,
    PauseResume,
    Stop,
}

impl HotkeyAction {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Start => "Ctrl+Alt+F6 — Bắt đầu tạo tờ khai tự động",
            Self::PauseResume => "Ctrl+Alt+F7 — Tạm dừng / Tiếp tục",
            Self::Stop => "Ctrl+Alt+F8 — Kết thúc",
        }
    }
}

pub struct Hotkeys {
    _manager: GlobalHotKeyManager,
    id_map: HashMap<u32, HotkeyAction>,
}

impl Hotkeys {
    pub fn register() -> anyhow::Result<Self> {
        let manager = GlobalHotKeyManager::new()?;
        let mods = Some(Modifiers::CONTROL | Modifiers::ALT);

        let mut id_map = HashMap::new();
        for (action, code) in [
            (HotkeyAction::Start, Code::F6),
            (HotkeyAction::PauseResume, Code::F7),
            (HotkeyAction::Stop, Code::F8),
        ] {
            let hk = HotKey::new(mods, code);
            match manager.register(hk) {
                Ok(_) => {
                    id_map.insert(hk.id(), action);
                }
                Err(e) => {
                    tracing::warn!("Không đăng ký được hotkey {:?}: {}", action, e);
                }
            }
        }

        Ok(Self {
            _manager: manager,
            id_map,
        })
    }

    /// Poll không chặn. Gọi mỗi frame trong egui.
    pub fn poll(&self) -> Option<HotkeyAction> {
        let ev = GlobalHotKeyEvent::receiver().try_recv().ok()?;
        // chỉ phản ứng khi key được NHẤN (Pressed)
        if ev.state != global_hotkey::HotKeyState::Pressed {
            return None;
        }
        self.id_map.get(&ev.id).copied()
    }
}
