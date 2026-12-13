import test from "node:test";
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";

import { byteOffsetToCodePointIndex } from "../results-view.js";

const WASM_PATH = new URL("../wasm/vwi_wasm_bg.wasm", import.meta.url);
const HAS_WASM = existsSync(WASM_PATH);

async function loadAuditor() {
  const { default: init, WasmAuditor } = await import("../wasm/vwi_wasm.js");
  await init({ module_or_path: await readFile(WASM_PATH) });
  return new WasmAuditor();
}

function isCombiningMark(ch) {
  return /^[\u0300-\u036f]$/.test(ch);
}

test(
  "audit() trên WASM thật: NFD remap đúng start/end, matched_span và standard",
  { skip: !HAS_WASM },
  async () => {
    const auditor = await loadAuditor();
    const nfc = "Bộ Giáo Dục Và Đào Tạo ban hành ngày 5 tháng 3 năm 2020.";
    const nfd = nfc.normalize("NFD");
    const nfdChars = Array.from(nfd);

    assert.notEqual(
      nfdChars.length,
      Array.from(nfc).length,
      "Ca test phải thực sự lệch số ký tự NFC/NFD",
    );

    const report = JSON.parse(auditor.audit(nfd, "administrative"));
    const findings = report.findings || [];
    assert.ok(findings.length >= 2, `Thiếu finding trên NFD: ${JSON.stringify(report)}`);

    for (const finding of findings) {
      assert.ok(
        Number.isInteger(finding.start) &&
          Number.isInteger(finding.end) &&
          finding.start < finding.end &&
          finding.end <= nfdChars.length,
        `Span ngoài biên NFD: ${JSON.stringify(finding)}`,
      );

      const slice = nfdChars.slice(finding.start, finding.end).join("");
      assert.equal(slice, finding.matched_span, "matched_span phải khớp bản NFD gốc");
      assert.equal(
        isCombiningMark(slice[0]),
        false,
        `Span không được bắt đầu bằng dấu tổ hợp: ${JSON.stringify(slice)}`,
      );

      if (finding.fix) {
        assert.ok(
          finding.fix.start < finding.fix.end &&
            finding.fix.end <= nfdChars.length,
          `Fix span ngoài biên NFD: ${JSON.stringify(finding.fix)}`,
        );
      }
    }

    const agency = findings.find(
      (finding) => finding.pattern_id === "DECREE30_AGENCY_CAPITALIZATION",
    );
    assert.ok(agency, "Thiếu DECREE30_AGENCY_CAPITALIZATION trên đầu vào NFD");
    assert.equal(agency.standard, "nd30-2020");
    assert.equal(agency.matched_span.normalize("NFC"), "Bộ Giáo Dục Và Đào Tạo");

    const date = findings.find((finding) => finding.pattern_id === "R1_DATE_PADDING");
    assert.ok(date, "Thiếu R1_DATE_PADDING trên đầu vào NFD");
    assert.equal(date.matched_span, "5");
  },
);

test(
  "check_text() trên WASM thật: byte offset NFD quy đổi đúng về code point",
  { skip: !HAS_WASM },
  async () => {
    const auditor = await loadAuditor();
    const text = "Doanh nghiệp dduowjc yêu cầu cung cấp hồ sơ.".normalize("NFD");

    const diagnostics = JSON.parse(auditor.check_text(text, false));
    assert.ok(Array.isArray(diagnostics));
    assert.ok(diagnostics.length > 0, "Phải có diagnostic Telex trên đầu vào NFD");

    const diag = diagnostics.find((item) => item.raw === "dduowjc");
    assert.ok(diag, `Không tìm thấy diagnostic 'dduowjc': ${JSON.stringify(diagnostics)}`);
    assert.equal(diag.source, "symbolic");

    // check_text trả offset BYTE UTF-8; cắt trực tiếp trên Buffer phải ra đúng từ gốc.
    const utf8 = Buffer.from(text, "utf8");
    assert.equal(utf8.subarray(diag.start, diag.end).toString("utf8"), "dduowjc");

    // Và byte offset phải quy đổi được về đúng code point của chuỗi NFD.
    const chars = Array.from(text);
    const start = byteOffsetToCodePointIndex(text, diag.start);
    const end = byteOffsetToCodePointIndex(text, diag.end);
    assert.ok(start < end && end <= chars.length);
    assert.equal(chars.slice(start, end).join(""), "dduowjc");
  },
);
