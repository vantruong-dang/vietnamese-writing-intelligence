import test from "node:test";
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";

import {
  DEFAULT_EXTENSION_SETTINGS,
  STORAGE_KEY_CONTEXT_HINTS,
  getContextHintsEnabled,
  subscribeContextHintsChange,
} from "../settings.js";
import {
  byteOffsetToCodePointIndex,
  clearRenderedContextHints,
  diagnosticsToFindings,
  filterItemsByContextHints,
  isContextHintItem,
  renderResultsList,
  splitTextByBytes,
} from "../results-view.js";
import { mountContextHintsController } from "../context-hints-controller.js";

const wait = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));

/** chrome.storage.local in-memory; onChanged bắn sau khi set() resolve như Chrome. */
function createMockChromeStorage(initial = {}) {
  const store = { ...initial };
  const listeners = new Set();

  globalThis.chrome = {
    storage: {
      local: {
        async get(defaults = {}) {
          const output = { ...defaults };
          for (const key of Object.keys(defaults)) {
            if (Object.hasOwn(store, key)) output[key] = store[key];
          }
          return output;
        },
        async set(patch) {
          const changes = {};
          for (const [key, nextValue] of Object.entries(patch)) {
            changes[key] = { oldValue: store[key], newValue: nextValue };
            store[key] = nextValue;
          }
          // Chrome phát onChanged ở nhịp sau, không đồng bộ trong set().
          setTimeout(() => {
            for (const listener of [...listeners]) listener(changes, "local");
          }, 0);
        },
      },
      onChanged: {
        addListener(listener) {
          listeners.add(listener);
        },
        removeListener(listener) {
          listeners.delete(listener);
        },
      },
    },
  };

  return {
    store,
    setExternal(patch) {
      return globalThis.chrome.storage.local.set(patch);
    },
  };
}

function createMockToggle(checked = false) {
  const listeners = new Map();
  return {
    checked,
    disabled: false,
    addEventListener(type, listener) {
      listeners.set(type, listener);
    },
    removeEventListener(type, listener) {
      if (listeners.get(type) === listener) listeners.delete(type);
    },
    async change(nextChecked) {
      this.checked = nextChecked;
      const listener = listeners.get("change");
      if (listener) await listener();
    },
  };
}

function createMockContainer() {
  return {
    innerHTML: "",
    insertAdjacentHTML(_position, html) {
      this.innerHTML += html;
    },
    querySelectorAll() {
      return [];
    },
  };
}

const HINT_DIAGNOSTIC = {
  start: 0,
  end: 6,
  raw: "bảo",
  suggestion: "bão",
  source: "context_hint",
  severity: "advisory",
};

test("Mặc định tắt, không đọc/ghi gì ngoài chrome.storage.local", async () => {
  createMockChromeStorage();
  assert.equal(DEFAULT_EXTENSION_SETTINGS.enableContextHints, false);
  assert.equal(await getContextHintsEnabled(), false);
});

test("filterItemsByContextHints giữ nguyên finding symbolic severity=advisory", () => {
  const symbolicAdvisory = {
    start: 1,
    end: 4,
    severity: "advisory",
    source: "symbolic",
    rule_id: "CONTEXT_SPELLING_ERROR",
  };
  const hint = { ...HINT_DIAGNOSTIC };

  assert.equal(isContextHintItem(symbolicAdvisory), false);
  assert.equal(isContextHintItem(hint), true);

  const filtered = filterItemsByContextHints([symbolicAdvisory, hint], false);
  assert.deepEqual(filtered, [symbolicAdvisory]);
  assert.equal(filterItemsByContextHints([symbolicAdvisory, hint], true).length, 2);
});

test("byteOffsetToCodePointIndex quy đổi đúng với tiếng Việt + emoji", () => {
  const text = "a😀ắb";
  assert.equal(byteOffsetToCodePointIndex(text, 0), 0);
  assert.equal(byteOffsetToCodePointIndex(text, 1), 1);
  assert.equal(byteOffsetToCodePointIndex(text, 5), 2);
  assert.equal(byteOffsetToCodePointIndex(text, 8), 3);
  assert.equal(byteOffsetToCodePointIndex(text, 9), 4);
});

test("splitTextByBytes cắt <=512 byte trên biên ký tự và giữ nguyên văn bản", () => {
  const text = "Câu tiếng Việt có dấu và emoji 😀. ".repeat(80);
  const chunks = splitTextByBytes(text, 512);

  assert.ok(chunks.length > 1);
  for (const chunk of chunks) {
    const bytes = Buffer.byteLength(chunk.text, "utf8");
    assert.ok(bytes <= 512, `chunk vượt 512 byte: ${bytes}`);
    assert.equal(Buffer.from(chunk.text, "utf8").toString("utf8"), chunk.text);
  }
  assert.equal(chunks.map((chunk) => chunk.text).join(""), text);
  assert.equal(chunks[0].startByte, 0);
  assert.equal(chunks.at(-1).endByte, Buffer.byteLength(text, "utf8"));
  for (let index = 1; index < chunks.length; index += 1) {
    assert.equal(chunks[index].startByte, chunks[index - 1].endByte);
  }
});

test("splitTextByBytes không ghép qua ranh giới dòng", () => {
  const text = "Tiêu đề ngắn\nĐoạn văn thứ hai vẫn ngắn.\nĐoạn ba.";
  const chunks = splitTextByBytes(text, 512);

  assert.ok(chunks.length >= 3);
  assert.equal(chunks.map((chunk) => chunk.text).join(""), text);
  for (const chunk of chunks) {
    const firstBreak = chunk.text.indexOf("\n");
    assert.ok(
      firstBreak === -1 || firstBreak === chunk.text.length - 1,
      `chunk ghép qua newline: ${JSON.stringify(chunk.text)}`
    );
  }
});

test("diagnosticsToFindings đổi byte -> code point, chống chồng lấn và trùng span", () => {
  const text = "Tôi đi học ở trường đại học.";
  const target = "trường";
  const startByte = Buffer.byteLength(text.slice(0, text.indexOf(target)), "utf8");
  const endByte = startByte + Buffer.byteLength(target, "utf8");
  const startCodePoint = Array.from(text.slice(0, text.indexOf(target))).length;

  const diagnostic = {
    start: startByte,
    end: endByte,
    raw: target,
    suggestion: "trường học",
    source: "context_hint",
    severity: "advisory",
  };

  const findings = diagnosticsToFindings([diagnostic, diagnostic], text, []);
  assert.equal(findings.length, 1);
  assert.equal(findings[0].start, startCodePoint);
  assert.equal(findings[0].end, startCodePoint + target.length);
  assert.equal(findings[0].is_context_hint, true);
  assert.equal(findings[0].severity, "advisory");

  const overlapping = diagnosticsToFindings([diagnostic], text, [
    { start: startCodePoint, end: startCodePoint + target.length },
  ]);
  assert.equal(overlapping.length, 0);
});

test("renderResultsList chỉ vẽ hint khi bật, append vào danh sách hiện có", () => {
  const container = createMockContainer();
  const hints = [
    {
      start: 0,
      end: 3,
      raw: "abc",
      suggestion: "abd",
      source: "context_hint",
      severity: "advisory",
      message: "thử",
    },
  ];

  assert.equal(renderResultsList(container, hints, { enableContextHints: false }), 0);
  assert.equal(container.innerHTML, "");

  container.innerHTML = "<div>symbolic</div>";
  const rendered = renderResultsList(container, hints, {
    enableContextHints: true,
    text: "abc def",
    append: true,
  });
  assert.equal(rendered, 1);
  assert.match(container.innerHTML, /<div>symbolic<\/div>/);
  assert.match(container.innerHTML, /data-context-hints-divider/);
  assert.match(container.innerHTML, /data-source="context_hint"/);
  assert.match(container.innerHTML, /Gợi ý ngữ cảnh/);

  clearRenderedContextHints(container);
});

test("controller: tắt mặc định thì refresh không gọi fetchHints", async () => {
  createMockChromeStorage();
  let fetchCalls = 0;
  const controller = await mountContextHintsController({
    toggleEl: createMockToggle(false),
    getCurrentText: () => "văn bản",
    fetchHints: async () => {
      fetchCalls += 1;
      return [];
    },
  });

  await controller.refresh("văn bản");
  assert.equal(fetchCalls, 0);
  assert.equal(controller.isEnabled(), false);
  controller.destroy();
});

test("controller: bật thì trả hint, tắt thì onClear chạy ngay và bỏ kết quả đến trễ", async () => {
  createMockChromeStorage();
  const toggle = createMockToggle(false);
  const seen = [];
  let clearCalls = 0;
  let resolveFetch;
  let fetchCalls = 0;

  const controller = await mountContextHintsController({
    toggleEl: toggle,
    getCurrentText: () => "văn bản",
    fetchHints: () => {
      fetchCalls += 1;
      return new Promise((resolve) => {
        resolveFetch = resolve;
      });
    },
    onHints: (hints) => seen.push(hints),
    onClear: () => {
      clearCalls += 1;
    },
  });

  const enabling = toggle.change(true);
  await wait(10);
  assert.equal(fetchCalls, 1);

  await toggle.change(false);
  assert.equal(clearCalls, 1);

  resolveFetch([HINT_DIAGNOSTIC]);
  await enabling;
  assert.equal(seen.length, 0, "kết quả đến sau khi tắt không được render");
  assert.equal(controller.isEnabled(), false);

  controller.destroy();
});

test("controller: bật nhận hint và đồng bộ thay đổi storage từ bề mặt khác", async () => {
  const storage = createMockChromeStorage();
  const toggle = createMockToggle(false);
  const seen = [];
  let clearCalls = 0;

  const controller = await mountContextHintsController({
    toggleEl: toggle,
    getCurrentText: () => "văn bản",
    fetchHints: async () => [HINT_DIAGNOSTIC],
    onHints: (hints) => seen.push(hints),
    onClear: () => {
      clearCalls += 1;
    },
  });

  await toggle.change(true);
  assert.equal(await getContextHintsEnabled(), true);
  assert.equal(seen.length, 1);
  assert.equal(seen[0][0].source, "context_hint");

  await storage.setExternal({ [STORAGE_KEY_CONTEXT_HINTS]: false });
  await wait(10);
  assert.equal(controller.isEnabled(), false);
  assert.equal(toggle.checked, false);
  assert.equal(clearCalls, 1);

  controller.destroy();
});

test("subscribeContextHintsChange chỉ phản ứng với đúng key/area", async () => {
  createMockChromeStorage();
  const seen = [];
  const unsubscribe = subscribeContextHintsChange((value) => seen.push(value));

  // Bắn trực tiếp qua mock storage.set (area local, đúng key).
  await globalThis.chrome.storage.local.set({ [STORAGE_KEY_CONTEXT_HINTS]: true });
  await wait(10);
  assert.deepEqual(seen, [true]);

  await globalThis.chrome.storage.local.set({ anotherKey: true });
  await wait(10);
  assert.deepEqual(seen, [true], "key khác không được kích hoạt listener");
  unsubscribe();
});

test(
  "wasm thật: VSM v1 load/check/unload",
  {
    skip:
      !existsSync(new URL("../wasm/vwi_wasm_bg.wasm", import.meta.url)) ||
      !existsSync(new URL("../models/model.vsm", import.meta.url)),
  },
  async () => {
    const { default: init, WasmAuditor } = await import("../wasm/vwi_wasm.js");
    await init({
      module_or_path: await readFile(
        new URL("../wasm/vwi_wasm_bg.wasm", import.meta.url),
      ),
    });
    const auditor = new WasmAuditor();
    const bytes = new Uint8Array(
      await readFile(new URL("../models/model.vsm", import.meta.url)),
    );
    assert.equal(auditor.load_vsm_model(bytes), true);
    const text =
      "Cơn bảo lớn đã đổ bộ vào bờ biển miền Trung. Chúng ta cần kiểm tra lỗi chính tả.";
    const hints = JSON.parse(auditor.check_text_vsm(text, 0.8185));
    assert.ok(Array.isArray(hints));
    for (const hint of hints) {
      assert.equal(hint.source, "context_hint");
      assert.ok(hint.start >= 0 && hint.end > hint.start);
    }
    auditor.unload_vsm_model();
    assert.deepEqual(JSON.parse(auditor.check_text_vsm(text, 0.8185)), []);
  },
);

test(
  "wasm thật: check_text(false) không sinh context_hint; hint không chồng symbolic",
  { skip: !existsSync(new URL("../wasm/vwi_wasm_bg.wasm", import.meta.url)) },
  async () => {
    const { default: init, WasmAuditor } = await import("../wasm/vwi_wasm.js");
    await init({
      module_or_path: await readFile(new URL("../wasm/vwi_wasm_bg.wasm", import.meta.url)),
    });
    const auditor = new WasmAuditor();
    const text = "Cơn bảo lớn đã đổ bộ vào bờ biển miền Trung. Chúng ta cần kiểm tra lỗi chính tả.";

    const off = JSON.parse(auditor.check_text(text, false));
    assert.ok(Array.isArray(off));
    for (const diagnostic of off) {
      assert.equal(diagnostic.source, "symbolic");
    }

    const on = JSON.parse(auditor.check_text(text, true));
    assert.ok(Array.isArray(on));
    const symbolic = on.filter((diagnostic) => diagnostic.source === "symbolic");
    const hints = on.filter((diagnostic) => diagnostic.source === "context_hint");
    for (const hint of hints) {
      assert.equal(hint.severity, "advisory");
      for (const finding of symbolic) {
        assert.equal(
          hint.start < finding.end && finding.start < hint.end,
          false,
          "hint chồng lấn finding symbolic",
        );
      }
    }

    // Hints phải quy đổi được về code point và nằm trong văn bản.
    const findings = diagnosticsToFindings(hints, text, []);
    for (const finding of findings) {
      assert.ok(finding.start >= 0 && finding.end <= Array.from(text).length);
      assert.ok(finding.end > finding.start);
    }
  },
);
