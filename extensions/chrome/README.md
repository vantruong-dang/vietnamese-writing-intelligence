# VWI Chrome Extension (WebAssembly 100% Offline)

Tiện ích mở rộng Chrome kiểm toán văn phong tiếng Việt chạy 100% Offline trên trình duyệt thông qua WebAssembly (WASM).

## 🌟 Tính năng nổi bật

- **100% Offline & Bảo mật tuyệt đối:** Không gửi bất kỳ ký tự nào của người dùng lên server (Zero-Cloud).
- **Tốc độ cực hạn:** Kiểm toán văn bản trong < 2ms với WebAssembly biên dịch từ Rust.
- **Tích hợp sẵn bộ từ điển & tri thức:** 72.500 từ vựng tiếng Việt, thuật toán tách từ Viterbi Trellis và 25+ luật ngữ pháp chức năng & phong cách tiếng Việt.
- **Hỗ trợ bôi đen trực tiếp:** Tự động bắt văn bản đang bôi đen trên Gmail, Google Docs, Facebook, Notion, v.v.
- **Gợi ý ngữ cảnh (Beta, opt-in):** Bật công tắc trong popup để chạy thêm mô hình ngữ cảnh `96/4` + bigram `.vbg`, hiển thị gợi ý màu xanh tách biệt với lỗi chính tả. Mặc định **tắt** để giữ nguyên hành vi `v0.3.2`.

## 🛠️ Hướng dẫn cài đặt thử nghiệm (Local Development)

### 1. Biên dịch WebAssembly
Nếu bạn chưa có thư mục `wasm/`, chạy lệnh sau từ thư mục gốc của repo:

```bash
wasm-pack build crates/vwi-wasm --target web --out-dir ../../extensions/chrome/wasm --release --features cascade
```

`--features cascade` là bắt buộc để `check_text(text, true)` thật sự chạy mô hình
ngữ cảnh. Nếu build thiếu feature này, extension vẫn hoạt động đúng nhưng công tắc
**Gợi ý ngữ cảnh (Beta)** sẽ không trả về gợi ý nào.

### 2. Chạy test JS (không cần Chrome)

```bash
node --test extensions/chrome/tests/context-hints-parity.test.mjs
```

Test kiểm tra mặc định tắt, lọc advisory không làm mất finding symbolic, quy đổi
offset byte → code point, chia chunk ≤512 byte, và (nếu đã build wasm) đầu ra thật
của `check_text(false/true)`.

### 3. Nạp tiện ích vào Chrome
1. Mở trình duyệt Google Chrome hoặc Microsoft Edge, truy cập:
   ```text
   chrome://extensions/
   ```
2. Bật công tắc **Developer mode** (Chế độ dành cho nhà phát triển) ở góc trên bên phải.
3. Bấm nút **Load unpacked** (Tải tiện ích đã giải nén).
4. Chọn thư mục `extensions/chrome`.
5. Biểu tượng **VWI** sẽ xuất hiện trên thanh công cụ của trình duyệt!

## 🔵 Gợi ý ngữ cảnh (Beta)

- Công tắc nằm dưới ô chọn **Ngữ vực**, mặc định **tắt**.
- Trạng thái lưu tại `chrome.storage.local` với khóa `vwiEnableContextHints`, đồng bộ giữa popup, side panel và tab studio qua `chrome.storage.onChanged`.
- Khi tắt: extension chỉ chạy `WasmAuditor.audit()` như `v0.3.2`; toàn bộ gợi ý xanh bị xóa ngay, kể cả kết quả `check_text` đến trễ.
- Khi bật: `check_text` chạy theo từng chunk ≤512 byte trên biên ký tự; gợi ý trả về được quy đổi từ offset byte sang code point và loại bỏ nếu chồng lấn finding symbolic.
- Gợi ý ngữ cảnh chỉ mang tính tham khảo, không tự động sửa và không cộng/trừ điểm văn phong.

## 📦 Đóng gói phát hành Chrome Web Store

Để tạo tệp `.zip` tải lên Chrome Web Store Developer Dashboard:

```bash
python scripts/package_chrome_extension.py
```

Tệp zip sẽ được tạo tại `dist/vwi-chrome-extension-v<version>.zip`.
