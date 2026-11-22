// VWI Background Service Worker - Quản lý Context Menu và Side Panel

function createMenu() {
  if (!chrome?.contextMenus) return;
  try {
    chrome.contextMenus.removeAll(() => {
      void chrome.runtime?.lastError;
      chrome.contextMenus.create(
        {
          id: "vwi_audit_selection",
          title: "Sửa lỗi gõ tiếng Việt với VWI",
          contexts: ["selection"]
        },
        () => {
          const err = chrome.runtime?.lastError;
          if (err && !String(err.message || "").includes("duplicate id")) {
            console.warn("[VWI] contextMenus.create:", err.message);
          }
        }
      );
    });
  } catch (err) {
    console.warn("[VWI] contextMenus error:", err);
  }
}

// Đăng ký menu và mở trang Chào mừng khi cài đặt lần đầu
chrome.runtime.onInstalled.addListener((details) => {
  createMenu();
  if (details.reason === "install") {
    chrome.tabs.create({ url: "welcome.html" })?.catch?.(() => {});
  }
});
chrome.runtime.onStartup.addListener(createMenu);

// Xử lý sự kiện click chuột phải
chrome.contextMenus.onClicked.addListener((info, tab) => {
  if (info.menuItemId !== "vwi_audit_selection" || !tab?.id) return;

  // 1. Mở Side Panel đồng bộ ngay lập tức để bảo toàn User Gesture
  // Ưu tiên truyền tabId theo chuẩn Chrome MV3
  chrome.sidePanel.open({ tabId: tab.id }).catch(() => {
    if (tab.windowId) {
      chrome.sidePanel.open({ windowId: tab.windowId }).catch((err) => {
        console.warn("Không thể mở Side Panel:", err);
      });
    }
  });

  // 2. Trích xuất văn bản bôi đen giữ nguyên xuống dòng (\n)
  chrome.scripting
    .executeScript({
      target: { tabId: tab.id },
      func: () => window.getSelection().toString()
    })
    .then((results) => {
      const rawText = results?.[0]?.result || info.selectionText || "";
      if (rawText.trim()) {
        // Không await: service worker có thể ngủ đông; luôn nuốt lỗi để không
        // tạo unhandled rejection làm treo các thao tác sau.
        chrome.storage.session
          .set({
            vwi_selected_text: rawText,
            vwi_timestamp: Date.now()
          })
          .catch(() => {});
        chrome.storage.local
          .set({
            selectedText: rawText,
            vwi_timestamp: Date.now()
          })
          .catch(() => {});
      }
    })
    .catch(() => {
      if (info.selectionText) {
        chrome.storage.session
          .set({
            vwi_selected_text: info.selectionText,
            vwi_timestamp: Date.now()
          })
          .catch(() => {});
        chrome.storage.local
          .set({
            selectedText: info.selectionText,
            vwi_timestamp: Date.now()
          })
          .catch(() => {});
      }
    });
});
