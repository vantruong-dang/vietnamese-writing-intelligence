// Quản lý trạng thái "Gợi ý ngữ cảnh (Beta)" trong chrome.storage.local.
//
// Mặc định TẮT để hành vi extension khớp tuyệt đối v0.3.2. Chỉ khi người dùng
// opt-in thì popup mới gọi WasmAuditor.check_text(..., true) và hiển thị các
// diagnostic source="context_hint" bằng màu xanh.

export const STORAGE_KEY_CONTEXT_HINTS = "vwiEnableContextHints";

export const DEFAULT_EXTENSION_SETTINGS = Object.freeze({
  enableContextHints: false,
});

const STORAGE_TIMEOUT_MS = 2000;

function withTimeout(promise, label) {
  let timer;
  const timeout = new Promise((_, reject) => {
    timer = setTimeout(
      () => reject(new Error(`${label} không phản hồi sau ${STORAGE_TIMEOUT_MS}ms`)),
      STORAGE_TIMEOUT_MS,
    );
  });
  return Promise.race([promise, timeout]).finally(() => clearTimeout(timer));
}

export async function getContextHintsEnabled() {
  if (!globalThis.chrome?.storage?.local) {
    return DEFAULT_EXTENSION_SETTINGS.enableContextHints;
  }
  try {
    const data = await withTimeout(
      chrome.storage.local.get({
        [STORAGE_KEY_CONTEXT_HINTS]: DEFAULT_EXTENSION_SETTINGS.enableContextHints,
      }),
      "Đọc cài đặt gợi ý ngữ cảnh",
    );
    return Boolean(data[STORAGE_KEY_CONTEXT_HINTS]);
  } catch (error) {
    console.debug("[VWI] Không đọc được cài đặt gợi ý ngữ cảnh:", error);
    return DEFAULT_EXTENSION_SETTINGS.enableContextHints;
  }
}

export async function setContextHintsEnabled(enabled) {
  const normalized = Boolean(enabled);
  if (globalThis.chrome?.storage?.local) {
    await withTimeout(
      chrome.storage.local.set({
        [STORAGE_KEY_CONTEXT_HINTS]: normalized,
      }),
      "Lưu cài đặt gợi ý ngữ cảnh",
    );
  }
  return normalized;
}

/**
 * Đồng bộ toggle giữa popup, side panel và tab studio đang mở.
 * Trả về hàm hủy đăng ký.
 */
export function subscribeContextHintsChange(listener) {
  if (!globalThis.chrome?.storage?.onChanged || typeof listener !== "function") {
    return () => {};
  }
  const onChanged = (changes, areaName) => {
    if (areaName !== "local" || !Object.hasOwn(changes, STORAGE_KEY_CONTEXT_HINTS)) {
      return;
    }
    listener(Boolean(changes[STORAGE_KEY_CONTEXT_HINTS].newValue));
  };
  chrome.storage.onChanged.addListener(onChanged);
  return () => chrome.storage.onChanged.removeListener(onChanged);
}
