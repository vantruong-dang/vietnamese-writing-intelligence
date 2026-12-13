// Tiện ích thuần cho danh sách kết quả + tách/ghép "Gợi ý ngữ cảnh".
//
// Lưu ý quan trọng về offset:
// - `WasmAuditor.audit()` trả finding theo offset **code point** (char của Rust).
// - `WasmAuditor.check_text()` trả diagnostic theo offset **byte UTF-8**.
// Vì vậy context hint phải quy đổi byte -> code point trước khi đưa vào
// renderer/textarea (DOM dùng UTF-16, popup.js đã có codePointToUtf16Index).

const PUNCTUATION = new Set([".", "!", "?", "\n", "\r"]);
export const CONTEXT_HINT_RULE_ID = "CONTEXT_HINT";

function utf8Length(codePoint) {
  if (codePoint <= 0x7f) return 1;
  if (codePoint <= 0x7ff) return 2;
  if (codePoint <= 0xffff) return 3;
  return 4;
}

/**
 * Một item là context hint khi Rust gắn source="context_hint".
 *
 * KHÔNG dùng `severity === "advisory"` làm tiêu chí duy nhất: các finding
 * symbolic như CONTEXT_SPELLING_ERROR cũng có severity "advisory". Nếu lọc
 * theo severity, khi tắt toggle sẽ làm mất finding hợp lệ của v0.3.2 -> sai
 * parity. `is_context_hint` là cờ phụ do results-view tự gắn.
 */
export function isContextHintItem(item) {
  return Boolean(item && (item.source === "context_hint" || item.is_context_hint === true));
}

export function filterItemsByContextHints(items, enableContextHints) {
  if (!Array.isArray(items)) return [];
  if (enableContextHints) return items;
  return items.filter((item) => !isContextHintItem(item));
}

export function countContextHints(items) {
  return filterItemsByContextHints(items, true).filter(isContextHintItem).length;
}

/**
 * Quy đổi offset byte UTF-8 (Rust check_text) sang offset code point.
 * Offset không nằm trên biên ký tự sẽ được làm tròn xuống.
 */
export function byteOffsetToCodePointIndex(text, byteOffset) {
  const target = Number(byteOffset);
  if (!Number.isFinite(target) || target <= 0) return 0;
  let bytes = 0;
  let codePoints = 0;
  for (const character of String(text ?? "")) {
    const length = utf8Length(character.codePointAt(0));
    if (bytes + length > target) return codePoints;
    bytes += length;
    codePoints += 1;
    if (bytes === target) return codePoints;
  }
  return codePoints;
}

/**
 * Chia văn bản thành chunk <= maxBytes, cắt đúng biên ký tự và ưu tiên dấu câu.
 * Port từ `split_text_chunks` trong crates/vwi-wasm/src/lib.rs để kết quả hint
 * nhất quán với lời gọi check_text(text, true) một lần.
 *
 * @returns {Array<{text: string, startByte: number, endByte: number, startCodePoint: number, endCodePoint: number}>}
 */
export function splitTextByBytes(text, maxBytes = 512) {
  const source = String(text ?? "");
  if (!source) return [];

  const codePoints = Array.from(source);
  const byteOffsets = new Array(codePoints.length + 1);
  byteOffsets[0] = 0;
  for (let index = 0; index < codePoints.length; index += 1) {
    byteOffsets[index + 1] =
      byteOffsets[index] + utf8Length(codePoints[index].codePointAt(0));
  }

  const capacity = Math.max(Number(maxBytes) || 512, 16);
  const totalBytes = byteOffsets[codePoints.length];
  const chunks = [];
  let chunkStart = 0;
  let lastPunctuation = -1;

  const pushChunk = (start, end) => {
    if (end <= start) return;
    chunks.push({
      text: codePoints.slice(start, end).join(""),
      startByte: byteOffsets[start],
      endByte: byteOffsets[end],
      startCodePoint: start,
      endCodePoint: end,
    });
  };

  for (let index = 0; index < codePoints.length; index += 1) {
    const end = index + 1;
    const endByte = byteOffsets[end];
    if (endByte - byteOffsets[chunkStart] > capacity) {
      let cut;
      if (lastPunctuation > chunkStart) {
        cut = lastPunctuation;
      } else {
        // safe_utf8_floor: lùi về biên ký tự gần nhất không vượt capacity.
        cut = chunkStart + 1;
        while (
          cut < end &&
          byteOffsets[cut + 1] - byteOffsets[chunkStart] <= capacity
        ) {
          cut += 1;
        }
      }
      if (cut > chunkStart) {
        pushChunk(chunkStart, cut);
        chunkStart = cut;
        lastPunctuation = -1;
      }
    }

    if (PUNCTUATION.has(codePoints[index]) && endByte > byteOffsets[chunkStart]) {
      lastPunctuation = end;
      // Xuống dòng là ranh giới cứng: không ghép tiêu đề với đoạn kế tiếp.
      const isLineBreak = codePoints[index] === "\n" || codePoints[index] === "\r";
      if (isLineBreak || endByte - byteOffsets[chunkStart] >= 64) {
        pushChunk(chunkStart, end);
        chunkStart = end;
        lastPunctuation = -1;
      }
    }
  }

  while (chunkStart < codePoints.length) {
    let nextEnd;
    if (totalBytes - byteOffsets[chunkStart] <= capacity) {
      nextEnd = codePoints.length;
    } else {
      nextEnd = chunkStart + 1;
      while (
        nextEnd < codePoints.length &&
        byteOffsets[nextEnd + 1] - byteOffsets[chunkStart] <= capacity
      ) {
        nextEnd += 1;
      }
    }
    if (nextEnd <= chunkStart) break;
    pushChunk(chunkStart, nextEnd);
    chunkStart = nextEnd;
  }

  return chunks;
}

function overlaps(start, end, findings) {
  return findings.some((finding) => {
    const left = Number(finding?.start);
    const right = Number(finding?.end);
    return Number.isFinite(left) && Number.isFinite(right) && left < end && start < right;
  });
}

/**
 * Chuyển diagnostic `source="context_hint"` (offset byte) thành finding tương
 * thích renderer hiện tại (offset code point), đồng thời loại span chồng lấn
 * với finding symbolic của v0.3.2.
 *
 * @param {Array<object>} diagnostics
 * @param {string} text
 * @param {Array<object>} existingFindings finding symbolic (offset code point)
 * @returns {Array<object>}
 */
export function diagnosticsToFindings(diagnostics, text, existingFindings = []) {
  if (!Array.isArray(diagnostics)) return [];
  const source = String(text ?? "");
  const symbolic = Array.isArray(existingFindings) ? existingFindings : [];
  const seen = new Set();
  const findings = [];

  for (const diagnostic of diagnostics) {
    if (!isContextHintItem(diagnostic)) continue;
    const startByte = Number(diagnostic.start);
    const endByte = Number(diagnostic.end);
    if (!Number.isFinite(startByte) || !Number.isFinite(endByte) || startByte >= endByte) {
      continue;
    }

    const start = byteOffsetToCodePointIndex(source, startByte);
    const end = byteOffsetToCodePointIndex(source, endByte);
    const raw = String(diagnostic.raw ?? "");
    const suggestion = String(diagnostic.suggestion ?? "");
    if (start >= end || !suggestion || raw === suggestion) continue;
    if (overlaps(start, end, symbolic)) continue;

    const key = `${start}:${end}:${raw}`;
    if (seen.has(key)) continue;
    seen.add(key);

    findings.push({
      start,
      end,
      raw,
      matched_span: raw,
      suggestion,
      rule_id: CONTEXT_HINT_RULE_ID,
      severity: "advisory",
      source: "context_hint",
      is_context_hint: true,
      message:
        "Cụm từ này có thể dùng sai ngữ cảnh. Đây là gợi ý tham khảo (Beta), không phải lỗi chắc chắn.",
    });
  }

  findings.sort((left, right) => left.start - right.start || left.end - right.end);
  return findings;
}

function escapeHtml(value) {
  return String(value ?? "")
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#039;");
}

/**
 * Xóa ngay các thẻ gợi ý đã render (dùng khi gạt toggle sang OFF, trước khi
 * render lại báo cáo symbolic).
 */
export function clearRenderedContextHints(containerEl) {
  if (!containerEl || typeof containerEl.querySelectorAll !== "function") return;
  containerEl
    .querySelectorAll('[data-source="context_hint"], [data-context-hints-divider]')
    .forEach((element) => element.remove());
}

/**
 * Render section "Gợi ý ngữ cảnh (Beta)" màu xanh, tách khỏi finding symbolic.
 * Mặc định append vào container hiện có để không ghi đè danh sách lỗi chuẩn.
 *
 * @returns {number} số hint đã render
 */
export function renderResultsList(containerEl, hints, ctx = {}) {
  if (!containerEl) return 0;
  const visible = filterItemsByContextHints(hints, Boolean(ctx.enableContextHints));
  if (visible.length === 0) return 0;

  const text = String(ctx.text ?? "");
  const chars = Array.from(text);
  let html = `
    <div class="context-hints-divider" data-context-hints-divider>
      <span>🔵 Gợi ý ngữ cảnh (Beta) · ${visible.length}</span>
      <span class="context-hints-note">Tham khảo, có thể báo nhầm</span>
    </div>
  `;

  for (const finding of visible) {
    const start = Number(finding.start) || 0;
    const end = Number(finding.end) || start;
    const startContext = Math.max(0, start - 30);
    const endContext = Math.min(chars.length, end + 30);
    const before = chars.slice(startContext, start).join("");
    const hit = chars.slice(start, end).join("") || String(finding.raw ?? "");
    const after = chars.slice(end, endContext).join("");
    const contextHtml = `${startContext > 0 ? "..." : ""}${escapeHtml(before)}<span class="snippet-text">${escapeHtml(hit)}</span>${escapeHtml(after)}${endContext < chars.length ? "..." : ""}`;
    const suggestion = String(finding.suggestion ?? "");

    html += `
      <div class="finding-card context-hint advisory" data-source="context_hint" data-start="${start}" data-end="${end}" title="Nhấp để chuyển đến vị trí gợi ý trong văn bản">
        <div class="finding-top">
          <div class="finding-rule">
            <span class="rule-name-vi">Gợi ý theo ngữ cảnh</span>
            <span class="rule-code-sub">(${CONTEXT_HINT_RULE_ID})</span>
          </div>
          <span class="severity-tag advisory">🔵 GỢI Ý</span>
        </div>
        <div class="snippet-context">${contextHtml}</div>
        <div class="finding-desc">${escapeHtml(finding.message || "Có thể dùng sai ngữ cảnh; đây là gợi ý tham khảo.")}</div>
        <div class="sugg-box sugg-instruction">
          <div class="sugg-text">💡 <b>Có thể sửa thành:</b> "${escapeHtml(suggestion)}"</div>
        </div>
      </div>
    `;
  }

  if (ctx.append === false) {
    containerEl.innerHTML = html;
  } else if (typeof containerEl.insertAdjacentHTML === "function") {
    containerEl.insertAdjacentHTML("beforeend", html);
  } else {
    containerEl.innerHTML = `${containerEl.innerHTML ?? ""}${html}`;
  }

  return visible.length;
}
