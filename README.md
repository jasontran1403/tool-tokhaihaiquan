# Tool Nhập Tờ Khai HQ — Mock UI (Rust + egui)

**Phiên bản 0.1.0** — chỉ có UI, worker giả lập (chưa thao tác trên ECUS5 thực).
Mục đích: validate luồng Fetch → Chọn → Start → Pause/Resume → Stop → Resume
và các dialog phụ trước khi gắn automation thật.

---

## 1. Yêu cầu build

**Trên máy build (chỉ cần 1 lần, không cần cài trên máy nhân viên):**

- Windows 10/11 (build native cho Windows)
- Rust toolchain: cài từ https://rustup.rs
  ```powershell
  # Sau khi cài rustup
  rustup default stable
  rustup target add x86_64-pc-windows-msvc
  ```
- Visual Studio Build Tools (cho linker MSVC). Khi cài rustup trên Windows,
  nó sẽ tự hỏi và hướng dẫn cài phần "C++ build tools".

**KHÔNG cần gì trên máy nhân viên** — chỉ copy file .exe là chạy.

---

## 2. Build

### Debug (dev, build nhanh ~30s)
```powershell
cargo run
```

### Release (ra file .exe cho khách, build 2-5 phút lần đầu)
```powershell
cargo build --release
```

File sinh ra:
```
target\release\tokhai_tool.exe   (≈ 10 MB)
```

### Giảm size thêm với UPX (tùy chọn, xuống ~3-5 MB)
```powershell
# Cài UPX: https://upx.github.io
upx --best --lzma target\release\tokhai_tool.exe
```

### Build có nhúng font tiếng Việt (portable 100%)
1. Bỏ file `font.ttf` (Noto Sans / Arial) vào `assets/`
2. Build:
   ```powershell
   cargo build --release --features embed_font
   ```

---

## 3. Deploy lên máy nhân viên

Chỉ cần copy:
```
tokhai_tool.exe    (bắt buộc)
font.ttf           (nếu không build với embed_font, muốn chắc hiển thị tiếng Việt)
```

Lần đầu chạy, app sẽ tự tạo file `tokhai.db` (SQLite) ngay bên cạnh exe.
**Không cần cài .NET, không cần cài Python, không cần cài gì cả.**

---

## 4. Phím tắt (global — hoạt động cả khi app không focus)

Chọn tổ hợp `Ctrl+Alt+F5..F8` vì **không đụng** với Windows và không đụng với
phím tắt thường dùng trong ECUS5.

| Phím            | Chức năng                     |
|-----------------|-------------------------------|
| `Ctrl+Alt+F5`   | Fetch tờ khai từ API         |
| `Ctrl+Alt+F6`   | Bắt đầu / Xử lý các TK đã chọn |
| `Ctrl+Alt+F7`   | Tạm dừng / Tiếp tục (toggle) |
| `Ctrl+Alt+F8`   | Kết thúc (dừng hẳn)          |

---

## 5. Tính năng đã có

- ✅ Form UI với table tờ khai, chọn nhiều, sort cột
- ✅ Nút Fetch → Mock API sinh 6 tờ khai ngẫu nhiên (1-18 hàng/tờ)
- ✅ Logic tách tự động khi tờ khai > 10 hàng → thành TK con `#...-1`, `#...-2`
- ✅ Nút Bắt đầu / Tạm dừng / Tiếp tục / Kết thúc + hotkey toàn cục
- ✅ Dialog xác nhận khi chọn TK đã xử lý: Xử lý lại tất cả / Bỏ qua TK đã xong / Huỷ
- ✅ **Overlay transparent + mouse-passthrough** ở góc phải màn hình khi chạy,
      hiển thị: trạng thái, TK hiện tại, bước, tiến độ
- ✅ Status bar + log panel real-time
- ✅ Persist state vào SQLite — mở lại app vẫn thấy TK đã xử lý
- ✅ Auto-recover khi crash: TK đang 'processing' → đánh dấu 'error' lần mở sau
- ✅ Font tiếng Việt: auto-detect font hệ thống hoặc file `font.ttf` cạnh exe

## 6. Chưa có (sẽ làm sau)

- ❌ Thao tác thực tế trên ECUS5 (worker đang mock, mỗi bước sleep 300ms)
- ❌ Fetch API thực — hiện là mock data
- ❌ Export báo cáo Excel

---

## 7. Cấu trúc mã nguồn

```
src/
├── main.rs        — entry point, config egui window
├── app.rs         — ToKhaiApp (state + UI render)
├── models.rs      — kiểu dữ liệu: Declaration, Item, WorkerCmd, ...
├── db.rs          — wrapper SQLite (migrations tự chạy khi mở)
├── mock_api.rs    — sinh data giả + logic tách > 10 hàng
├── worker.rs      — thread xử lý, pause/stop, giả lập các bước
├── hotkeys.rs     — đăng ký global hotkey
└── overlay.rs     — viewport overlay transparent góc màn hình

migrations/
└── 001_init.sql   — schema SQLite (tự inject bằng include_str!)

assets/
└── (font.ttf, icon.ico — tùy chọn)
```

### Sau này gắn automation thực:
Mở `src/worker.rs`, thay block "MOCK các bước xử lý" bằng gọi
`uiautomation` crate để điều khiển ECUS5. Toàn bộ UI, hotkey, overlay,
DB không phải sửa.

---

## 8. Troubleshooting

### "font tiếng Việt bị lỗi"
- Xem `assets/README.md` → chọn 1 trong 3 cách load font.

### "không đăng ký được hotkey"
- Phím tắt có thể đã bị app khác giữ (TeamViewer, Skype…). Xem log để biết.
- Có thể đổi phím trong `src/hotkeys.rs` → rebuild.

### "crash khi khởi động"
- Xóa file `tokhai.db` cạnh exe → chạy lại (app sẽ tạo mới).
- Xem log ở terminal (nếu chạy debug) hoặc Event Viewer Windows.
