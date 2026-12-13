import test from "node:test";
import assert from "node:assert/strict";
import vm from "node:vm";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";

import { mountContextHintsController } from "../context-hints-controller.js";
import { STORAGE_KEY_CONTEXT_HINTS } from "../settings.js";

const wait = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));

// ---------------------------------------------------------------------------
// 1. Unit test context-hints-controller.cancel()
// ---------------------------------------------------------------------------
test("controller.cancel() vô hiệu hóa fetchHints đang chạy mà không gọi onHints/onClear", async () => {
  const listeners = new Set();
  globalThis.chrome = {
    storage: {
      local: {
        async get() {
          return { [STORAGE_KEY_CONTEXT_HINTS]: true };
        },
        async set() {},
      },
      onChanged: {
        addListener(fn) {
          listeners.add(fn);
        },
        removeListener(fn) {
          listeners.delete(fn);
        },
      },
    },
  };

  let shouldContinueAfterCancel = true;
  let releaseFetch = null;
  let onHintsCount = 0;
  let onClearCount = 0;

  const controller = await mountContextHintsController({
    toggleEl: { checked: false, disabled: false, addEventListener() {}, removeEventListener() {} },
    getCurrentText: () => "Từ dó ta đi xét",
    fetchHints: (_text, { shouldContinue }) =>
      new Promise((resolve) => {
        releaseFetch = () => {
          shouldContinueAfterCancel = shouldContinue();
          resolve([{ start: 3, end: 6, raw: "dó", suggestion: "đó", source: "context_hint" }]);
        };
      }),
    onHints: () => {
      onHintsCount += 1;
    },
    onClear: () => {
      onClearCount += 1;
    },
  });

  const pending = controller.refresh();
  controller.cancel();
  releaseFetch();
  await pending;

  assert.equal(shouldContinueAfterCancel, false);
  assert.equal(onHintsCount, 0);
  assert.equal(onClearCount, 0);
  controller.destroy();
});

// ---------------------------------------------------------------------------
// 2. Integration harness nạp popup.js thật + WASM thật (vwi_wasm_bg.wasm)
// ---------------------------------------------------------------------------
function createClassList(el) {
  const set = new Set();
  return {
    add: (...names) => names.forEach((n) => set.add(n)),
    remove: (...names) => names.forEach((n) => set.delete(n)),
    contains: (name) => set.has(name),
    toggle: (name, force) => {
      if (force === undefined) return set.has(name) ? (set.delete(name), false) : (set.add(name), true);
      if (force) set.add(name);
      else set.delete(name);
      return Boolean(force);
    },
  };
}

function createFakeElement(id = "", initial = {}) {
  const listeners = new Map();
  const el = {
    id,
    value: initial.value ?? "",
    checked: initial.checked ?? false,
    disabled: false,
    innerHTML: "",
    innerText: "",
    textContent: "",
    title: "",
    scrollTop: 0,
    focused: false,
    dataset: {},
    style: { display: "" },
    offsetWidth: 1,
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, new Set());
      listeners.get(type).add(fn);
    },
    removeEventListener(type, fn) {
      listeners.get(type)?.delete(fn);
    },
    dispatchEvent(event) {
      const evt = typeof event === "string" ? { type: event } : event;
      evt.target ??= el;
      for (const fn of listeners.get(evt.type) ?? []) fn(evt);
      return true;
    },
    focus() {
      el.focused = true;
      globalThis.document.activeElement = el;
    },
    blur() {
      if (globalThis.document.activeElement === el) globalThis.document.activeElement = null;
    },
    querySelectorAll(selector) {
      if (selector.includes("data-source")) return [];
      return [];
    },
    insertAdjacentHTML(_pos, html) {
      el.innerHTML += html;
    },
    setSelectionRange() {},
  };
  el.classList = createClassList(el);
  return el;
}

function extractCards(html, selectorKind) {
  const pattern =
    selectorKind === "hint"
      ? /<div class="finding-card context-hint[^"]*"[^>]*data-start="(\d+)" data-end="(\d+)"/g
      : /<div class="finding-card (?!context-hint)[^"]*" data-start="(\d+)" data-end="(\d+)"/g;
  return [...html.matchAll(pattern)].map((m) => ({
    start: Number(m[1]),
    end: Number(m[2]),
  }));
}

async function mountRealPopup() {
  const storageData = {};
  const storageListeners = new Set();
  const localStore = new Map();
  const elements = new Map([
    ["txtInput", createFakeElement("txtInput")],
    ["btnAudit", createFakeElement("btnAudit")],
    ["btnGetSelection", createFakeElement("btnGetSelection")],
    ["btnClear", createFakeElement("btnClear")],
    ["registerSelect", createFakeElement("registerSelect", { value: "general" })],
    ["btnSidePanel", createFakeElement("btnSidePanel")],
    ["btnOpenStudio", createFakeElement("btnOpenStudio")],
    ["btnToggleMode", createFakeElement("btnToggleMode")],
    ["lblModeIcon", createFakeElement("lblModeIcon")],
    ["lblMode", createFakeElement("lblMode")],
    ["resultsBox", createFakeElement("resultsBox")],
    ["scoreCard", createFakeElement("scoreCard")],
    ["syncStatus", createFakeElement("syncStatus")],
    ["scoreValue", createFakeElement("scoreValue")],
    ["metaInfo", createFakeElement("metaInfo")],
    ["findingsContainer", createFakeElement("findingsContainer")],
    ["emptyNotice", createFakeElement("emptyNotice")],
    ["toggleContextHints", createFakeElement("toggleContextHints", { checked: false })],
  ]);

  const docListeners = new Map();
  globalThis.localStorage = {
    getItem: (k) => (localStore.has(k) ? localStore.get(k) : null),
    setItem: (k, v) => localStore.set(k, String(v)),
    removeItem: (k) => localStore.delete(k),
  };
  globalThis.window = { innerWidth: 420, addEventListener() {} };
  globalThis.document = {
    hidden: false,
    activeElement: null,
    body: { appendChild() {} },
    getElementById: (id) => elements.get(id) ?? null,
    createElement: (tag) => createFakeElement(tag),
    querySelectorAll: () => [],
    addEventListener(type, fn) {
      if (!docListeners.has(type)) docListeners.set(type, new Set());
      docListeners.get(type).add(fn);
    },
  };
  globalThis.chrome = {
    runtime: {
      getURL: (path) => new URL(`../${path}`, import.meta.url).href,
    },
    storage: {
      session: {
        async get() {
          return {};
        },
        async remove() {},
      },
      local: {
        async get(keys) {
          if (Array.isArray(keys)) {
            const out = {};
            for (const k of keys) if (Object.hasOwn(storageData, k)) out[k] = storageData[k];
            return out;
          }
          const out = { ...(keys || {}) };
          for (const k of Object.keys(out)) if (Object.hasOwn(storageData, k)) out[k] = storageData[k];
          return out;
        },
        async set(patch) {
          const changes = {};
          for (const [k, v] of Object.entries(patch)) {
            changes[k] = { oldValue: storageData[k], newValue: v };
            storageData[k] = v;
          }
          setTimeout(() => {
            for (const fn of [...storageListeners]) fn(changes, "local");
          }, 0);
        },
        async remove(k) {
          delete storageData[k];
        },
      },
      onChanged: {
        addListener: (fn) => storageListeners.add(fn),
        removeListener: (fn) => storageListeners.delete(fn),
      },
    },
  };

  const wasmBytes = await readFile(new URL("../wasm/vwi_wasm_bg.wasm", import.meta.url));
  const modelBytes = await readFile(new URL("../models/model.vsm", import.meta.url));
  globalThis.fetch = async (url) => {
    const filePath = typeof url === "string" ? url : fileURLToPath(url);
    if (String(filePath).endsWith("model.vsm")) {
      return new Response(modelBytes, { status: 200 });
    }
    assert.ok(String(filePath).endsWith("vwi_wasm_bg.wasm"));
    return new Response(wasmBytes, {
      status: 200,
      headers: { "content-type": "application/wasm" },
    });
  };

  await import(`../popup.js?case=${Date.now()}_${Math.random()}`);
  // Chờ initApp() hoàn tất WASM + controller mount.
  await wait(80);
  return { elements };
}

test("popup.js edge cases 1-3 trên WASM thật", async (t) => {
  const { elements } = await mountRealPopup();
  const txtInput = elements.get("txtInput");
  const btnAudit = elements.get("btnAudit");
  const btnClear = elements.get("btnClear");
  const registerSelect = elements.get("registerSelect");
  const toggle = elements.get("toggleContextHints");
  const syncStatus = elements.get("syncStatus");
  const scoreCard = elements.get("scoreCard");
  const resultsBox = elements.get("resultsBox");
  const findingsContainer = elements.get("findingsContainer");

  await t.test("Edge case 2: btnAudit & registerSelect không .trim(), offset khớp tuyệt đối", async () => {
    const raw = "\uFEFF  Từ dó ta đi xét 2 trường hợp sau :\n";
    txtInput.value = raw;
    btnAudit.dispatchEvent("click");

    let symbolic = extractCards(findingsContainer.innerHTML, "symbolic");
    assert.equal(symbolic.length, 1);
    const chars = Array.from(raw);
    assert.equal(chars.slice(symbolic[0].start, symbolic[0].end).join(""), " :");

    // Bật Gợi ý ngữ cảnh (Beta) -> kiểm tra hint "dó" -> "đó" giữ nguyên offset
    toggle.checked = true;
    toggle.dispatchEvent("change");
    await wait(120);

    let hints = extractCards(findingsContainer.innerHTML, "hint");
    for (const hint of hints) {
      assert.ok(hint.start >= 0 && hint.end > hint.start);
      assert.ok(hint.end <= chars.length);
    }

    // Đổi Ngữ vực giữ nguyên raw (không .trim())
    registerSelect.value = "administrative";
    registerSelect.dispatchEvent("change");
    await wait(120);

    symbolic = extractCards(findingsContainer.innerHTML, "symbolic");
    hints = extractCards(findingsContainer.innerHTML, "hint");
    assert.equal(chars.slice(symbolic[0].start, symbolic[0].end).join(""), " :");
    for (const hint of hints) {
      assert.ok(hint.start >= 0 && hint.end > hint.start);
      assert.ok(hint.end <= chars.length);
    }
  });

  await t.test("Leading ASCII whitespace & short symbols không treo WASM và giữ đúng offset", async () => {
    const raw = "  Từ dó ta đi xét 2 trường hợp sau :\n";
    txtInput.value = raw;
    btnAudit.dispatchEvent("click");
    await wait(120);

    const chars = Array.from(raw);
    const symbolic = extractCards(findingsContainer.innerHTML, "symbolic");
    const hints = extractCards(findingsContainer.innerHTML, "hint");
    assert.equal(symbolic.length, 1);
    assert.equal(chars.slice(symbolic[0].start, symbolic[0].end).join(""), " :");
    for (const hint of hints) {
      assert.ok(hint.start >= 0 && hint.end > hint.start);
      assert.ok(hint.end <= chars.length);
    }

    txtInput.value = "   [   ";
    btnAudit.dispatchEvent("click");
    await wait(80);
    assert.equal(extractCards(findingsContainer.innerHTML, "hint").length, 0);
  });

  await t.test("Edge case 1: gõ nhanh trên văn bản >512B hủy lượt hint cũ, không ghi đè Đang nhập", async () => {
    const longOld =
      "Nhà trường tạo điều kiện cho các em thõa mãn nhu cầu học tập. ".repeat(12);
    assert.ok(Buffer.byteLength(longOld, "utf8") > 512);

    txtInput.value = longOld;
    btnAudit.dispatchEvent("click");
    // Nhường 1 tick để chunk 1 bắt đầu chạy nhưng chưa xong hết các chunk sau
    await wait(1);

    // Người dùng gõ văn bản mới ngay lập tức
    const nextText = "Hôm nay trời đẹp quá.";
    txtInput.value = nextText;
    txtInput.dispatchEvent("input");

    assert.equal(syncStatus.innerText, "○ Đang nhập...");
    assert.equal(scoreCard.classList.contains("results-stale"), true);

    // Chờ quá thời gian fetch cũ nhưng trước khi debounce 350ms chạy xong
    await wait(120);
    assert.equal(syncStatus.innerText, "○ Đang nhập...");
    assert.equal(extractCards(findingsContainer.innerHTML, "hint").length, 0);

    // Chờ hết debounce 350ms + VSM cho văn bản mới
    await wait(320);
    assert.ok(syncStatus.innerText.includes("Vừa kiểm tra"));
    const nextChars = Array.from(nextText);
    for (const hint of extractCards(findingsContainer.innerHTML, "hint")) {
      assert.ok(hint.start >= 0 && hint.end > hint.start);
      assert.ok(hint.end <= nextChars.length);
    }
  });

  await t.test("Edge case 3: btnClear và xóa trắng bằng input dọn sạch timer, state và hint", async () => {
    txtInput.value = "Nhà trường tạo điều kiện cho các em thõa mãn nhu cầu học tập.";
    txtInput.dispatchEvent("input");

    // Bấm Xóa khi debounce đang chờ
    btnClear.dispatchEvent("click");
    assert.equal(txtInput.value, "");
    assert.equal(txtInput.focused, true);
    assert.equal(resultsBox.style.display, "none");
    assert.equal(findingsContainer.innerHTML, "");
    assert.equal(syncStatus.innerText, "• Sẵn sàng");

    await wait(380);
    assert.equal(resultsBox.style.display, "none");
    assert.equal(findingsContainer.innerHTML, "");

    // Bật/tắt toggle không được làm hồi sinh báo cáo cũ
    toggle.checked = false;
    toggle.dispatchEvent("change");
    await wait(40);
    toggle.checked = true;
    toggle.dispatchEvent("change");
    await wait(40);
    assert.equal(resultsBox.style.display, "none");
    assert.equal(findingsContainer.innerHTML, "");

    // Xóa trắng thành khoảng trắng qua input cũng reset sạch
    txtInput.value = "Từ dó ta đi xét";
    btnAudit.dispatchEvent("click");
    await wait(80);
    assert.equal(resultsBox.style.display, "flex");

    txtInput.value = "   \n ";
    txtInput.dispatchEvent("input");
    assert.equal(resultsBox.style.display, "none");
    assert.equal(findingsContainer.innerHTML, "");
    assert.equal(syncStatus.innerText, "• Sẵn sàng");
  });
});

// ---------------------------------------------------------------------------
// 3. Test background.js thật (classic Service Worker via vm.runInNewContext)
// ---------------------------------------------------------------------------
test("Edge case 4: background.js tiêu thụ chrome.runtime.lastError và giữ đúng ID menu", async () => {
  const source = await readFile(new URL("../background.js", import.meta.url), "utf8");
  const installedListeners = [];
  const startupListeners = [];
  const createdTabs = [];
  const createdMenus = [];
  const warnings = [];
  let lastErrorReads = 0;
  let nextLastError = { message: "Cannot create item with duplicate id vwi_audit_selection" };

  const chromeMock = {
    runtime: {
      get lastError() {
        lastErrorReads += 1;
        return nextLastError;
      },
      onInstalled: { addListener: (fn) => installedListeners.push(fn) },
      onStartup: { addListener: (fn) => startupListeners.push(fn) },
    },
    contextMenus: {
      removeAll(cb) {
        cb?.();
      },
      create(opts, cb) {
        createdMenus.push(opts);
        cb?.();
      },
      onClicked: { addListener() {} },
    },
    tabs: {
      create(opts) {
        createdTabs.push(opts);
        return Promise.resolve();
      },
    },
    sidePanel: { open: () => Promise.resolve() },
    scripting: { executeScript: () => Promise.resolve([]) },
    storage: {
      session: { set: () => Promise.resolve() },
      local: { set: () => Promise.resolve() },
    },
  };

  vm.runInNewContext(source, {
    chrome: chromeMock,
    console: { warn: (...args) => warnings.push(args.join(" ")) },
    Date,
  });

  // 1. onInstalled với duplicate id -> đọc lastError trong cả removeAll & create, không warn
  installedListeners[0]({ reason: "install" });
  assert.equal(createdMenus.length, 1);
  assert.equal(createdMenus[0].id, "vwi_audit_selection");
  assert.equal(createdTabs[0].url, "welcome.html");
  assert.equal(lastErrorReads, 2);
  assert.equal(warnings.length, 0);

  // 2. onStartup với lỗi khác duplicate id -> vẫn đọc lastError và ghi console.warn
  nextLastError = { message: "Unexpected contextMenus failure" };
  startupListeners[0]();
  assert.equal(lastErrorReads, 4);
  assert.equal(warnings.length, 1);
  assert.ok(warnings[0].includes("Unexpected contextMenus failure"));
});
