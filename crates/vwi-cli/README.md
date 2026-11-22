# `vwi-cli` — Vietnamese Writing Intelligence Native CLI & MCP Server

[![Crates.io](https://img.shields.io/crates/v/vwi-cli.svg)](https://crates.io/crates/vwi-cli)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](https://opensource.org/licenses/MIT)

`vwi` is a standalone, zero-dependency native binary and Model Context Protocol (MCP) server for auditing Vietnamese prose, detecting translationese (Tây hóa), AI clichés, bureaucratic padding, and functional Topic-Comment violations based on Prof. Cao Xuân Hạo's linguistic framework.

## Installation

```bash
cargo install vwi-cli
```

Bản có **Gợi ý ngữ cảnh (Beta)** cần bật feature `cascade`:

```bash
cargo install vwi-cli --features cascade
```

## Quick Start

```bash
# Quick audit of a file with colored terminal report
vwi check document.md

# Detailed semantic audit with immutable anchor verification & JSON output
vwi audit document.md --anchor "100 Gbps" --anchor "TP.HCM" --format json

# Strict CI/CD gate: fail if quality score drops below 85/100
vwi check document.md --fail-under 85 --major-only

# Tokenize and tag Universal Dependencies POS with Viterbi Trellis
vwi tokenize "Học sinh học sinh học tại trường." --pos

# Start native stdio MCP Server for Claude Desktop / Cursor
vwi mcp
```

## Quét file/thư mục cho mọi dự án (`scan`)

`check` có alias `scan` và `lint`. Khi truyền nhiều đường dẫn, một thư mục,
`--stdin`, `--ext` hoặc `--context-hints`, CLI chuyển sang chế độ quét:

```bash
# Quét toàn bộ tài liệu markdown/text trong dự án
vwi scan README.md docs/ --ext md,txt

# Quét code Python/Rust/TypeScript (chỉ khi chỉ định rõ --ext)
vwi scan src/ --ext py,rs,ts --format json

# Bật Gợi ý ngữ cảnh (Beta) cho một bản nháp
vwi scan drafts/bao-cao.md --context-hints

# Đọc từ stdin (PowerShell 7 / UTF-8 pipe)
Get-Content note.md -Raw | vwi scan --stdin
```

Mặc định khi quét thư mục:

- Bỏ qua `.git`, `target`, `node_modules`, `dist`, `build`, `__pycache__`, `.venv`, `venv`, `.pytest_cache`, `.idea`, `.vscode`.
- Chỉ đọc các đuôi tài liệu/cấu hình (`md`, `txt`, `rst`, `html`, `json`, `yaml`, `toml`, ...). Dùng `--ext` để mở rộng sang code.
- Bỏ qua lock file (`package-lock.json`, `Cargo.lock`, ...), file `.min.js`/`.map` và file không phải UTF-8 khi duyệt thư mục.

Định dạng và exit code:

- `--format text` (mặc định): `file:line:col: [ERROR|ADVISORY] "raw" -> "suggestion"`.
- `--format json`: object `{ filesChecked, errorCount, advisoryCount, contextHintsEnabled, issues[] }`; mỗi issue có `file`, `line`, `column`, `start`, `end` (byte UTF-8), `raw`, `suggestion`, `source`, `severity`.
- Exit `0`: không có `[ERROR]` (advisory vẫn có thể xuất hiện).
- Exit `1`: có ít nhất một `[ERROR]` (Major/Critical).
- Exit `2`: lỗi tham số, đường dẫn hoặc đọc/ghi file.

`[ADVISORY]` gồm finding symbolic mức Minor/Suggestion/Advisory và toàn bộ
`context_hint`. `--context-hints` mặc định tắt; nếu build không có feature
`cascade`, cờ vẫn được chấp nhận nhưng CLI cảnh báo và bỏ qua lớp gợi ý.

> **Windows PowerShell 5.1:** khi pipe văn bản tiếng Việt vào `--stdin`, đặt
> `$OutputEncoding = [System.Text.UTF8Encoding]::new($false)` trước, hoặc quét
> trực tiếp file/thư mục để tránh lỗi mã hóa của pipe.
