# assets/

## Font tiếng Việt

Font mặc định của egui KHÔNG hỗ trợ tiếng Việt (ĐĂNG KÝ sẽ ra ĐĂ KÝ). Có 3 cách:

### Cách 1 — Dễ nhất: để app tự tìm font Windows (mặc định)
Không cần làm gì. App sẽ tự load `C:\Windows\Fonts\segoeui.ttf` khi chạy
trên Windows. Trên máy nhân viên Windows 10/11, Segoe UI luôn có sẵn.

### Cách 2 — Kèm file font cạnh exe (khuyên dùng khi muốn kiểm soát)
Tải **Noto Sans Regular** (hoặc font Unicode bất kỳ) từ:
https://fonts.google.com/noto/specimen/Noto+Sans

Đổi tên file thành `font.ttf` và để cạnh `tokhai_tool.exe`:
```
/
├── tokhai_tool.exe
├── font.ttf          ← đây
└── tokhai.db
```

App sẽ tự detect và load.

### Cách 3 — Nhúng font thẳng vào exe (portable 100%)
1. Bỏ file font vào `assets/font.ttf`
2. Build với feature: `cargo build --release --features embed_font`
→ exe tự chứa font, không cần kèm file ngoài.

## Icon

Nếu muốn exe có icon đẹp:
- Bỏ file `icon.ico` vào thư mục này
- Build lại, icon sẽ được nhúng vào exe tự động (xem `build.rs`)
