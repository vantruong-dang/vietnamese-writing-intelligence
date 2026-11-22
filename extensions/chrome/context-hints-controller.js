// Bộ điều khiển dùng chung cho popup, side panel và tab studio.
//
// Trách nhiệm:
// - Nạp/lưu cờ opt-in trong chrome.storage.local (mặc định false).
// - Gọi fetchHints (check_text) chỉ khi cờ bật.
// - Hủy kết quả đến trễ nếu người dùng đã tắt toggle hoặc đã gõ văn bản mới.
// - Xóa ngay gợi ý xanh khi tắt, không cần reload.

import {
  getContextHintsEnabled,
  setContextHintsEnabled,
  subscribeContextHintsChange,
} from "./settings.js";
import { isContextHintItem } from "./results-view.js";

/**
 * @param {object} deps
 * @param {HTMLInputElement | null} deps.toggleEl
 * @param {() => string} deps.getCurrentText
 * @param {(text: string, options: { shouldContinue: () => boolean }) => Promise<Array<object>>} deps.fetchHints
 * @param {(hints: Array<object>, text: string) => void} [deps.onHints]
 * @param {() => void} [deps.onClear]
 * @param {(error: unknown) => void} [deps.onError]
 * @param {(enabled: boolean) => void} [deps.onStateChange]
 */
export async function mountContextHintsController(deps) {
  const { toggleEl, getCurrentText, fetchHints, onHints, onClear, onError, onStateChange } =
    deps;

  let enabled = await getContextHintsEnabled();
  let sequence = 0;
  let destroyed = false;

  const setToggle = () => {
    if (toggleEl) toggleEl.checked = enabled;
  };
  setToggle();

  const notifyState = () => {
    if (typeof onStateChange === "function") onStateChange(enabled);
  };

  const invalidate = () => {
    sequence += 1;
  };

  const clear = () => {
    invalidate();
    if (typeof onClear === "function") onClear();
  };

  const run = async (textOverride) => {
    if (!enabled) return [];
    const text =
      typeof textOverride === "string" ? textOverride : (getCurrentText?.() ?? "");
    if (!text.trim()) {
      if (typeof onHints === "function") onHints([], text);
      return [];
    }

    const requestId = ++sequence;
    const shouldContinue = () =>
      !destroyed && enabled && requestId === sequence;

    try {
      const diagnostics = await fetchHints(text, { shouldContinue });
      if (!shouldContinue()) return [];
      const hints = Array.isArray(diagnostics)
        ? diagnostics.filter(isContextHintItem)
        : [];
      if (typeof onHints === "function") onHints(hints, text);
      return hints;
    } catch (error) {
      if (shouldContinue() && typeof onError === "function") onError(error);
      return [];
    }
  };

  const handleToggleChange = async () => {
    if (!toggleEl) return;
    const next = Boolean(toggleEl.checked);
    const previous = enabled;
    toggleEl.disabled = true;
    try {
      enabled = await setContextHintsEnabled(next);
    } catch (error) {
      enabled = previous;
      toggleEl.disabled = false;
      setToggle();
      if (typeof onError === "function") onError(error);
      return;
    }
    // Mở khóa ngay sau khi ghi storage để người dùng vẫn gạt tắt được
    // trong lúc cascade đang chạy (kết quả cũ sẽ bị invalidate).
    toggleEl.disabled = false;
    setToggle();
    notifyState();
    if (enabled) {
      await run();
    } else {
      // invalidation + onClear chạy đồng bộ, gợi ý xanh biến mất ngay.
      clear();
    }
  };

  toggleEl?.addEventListener("change", handleToggleChange);

  // chrome.storage.onChanged cũng bắn cho chính tab vừa ghi. Bỏ qua nếu giá trị
  // không đổi để tránh chạy check_text hai lần khi người dùng bấm toggle.
  const unsubscribe = subscribeContextHintsChange((next) => {
    if (destroyed) return;
    const nextEnabled = Boolean(next);
    if (nextEnabled === enabled) {
      setToggle();
      return;
    }
    enabled = nextEnabled;
    setToggle();
    notifyState();
    if (enabled) {
      run();
    } else {
      clear();
    }
  });

  return {
    isEnabled: () => enabled,
    refresh: run,
    cancel: invalidate,
    clear,
    destroy() {
      destroyed = true;
      invalidate();
      toggleEl?.removeEventListener("change", handleToggleChange);
      unsubscribe();
    },
  };
}
