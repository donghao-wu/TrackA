import { invoke } from "@tauri-apps/api/core";

export async function copyTextToClipboard(text: string): Promise<boolean> {
  if (typeof navigator !== "undefined" && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // WKWebView on macOS may reject navigator.clipboard after async IPC calls; fall through
    }
  }
  try {
    const ta = document.createElement("textarea");
    ta.value = text;
    ta.setAttribute("readonly", "true");
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    ta.style.pointerEvents = "none";
    document.body.appendChild(ta);
    ta.select();
    const ok = document.execCommand("copy");
    document.body.removeChild(ta);
    if (ok) return true;
  } catch {
    // Fall back to OS-native clipboard helper command
  }
  try {
    const ok = await invoke<boolean>("cmd_copy_to_clipboard", { text });
    return Boolean(ok);
  } catch {
    return false;
  }
}
