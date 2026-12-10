const IS_MAC_CACHED: boolean =
  typeof navigator !== "undefined" &&
  /mac|darwin/i.test(navigator.platform || navigator.userAgent || "");

export function isMacOS(): boolean {
  return IS_MAC_CACHED;
}

const MAC_KEY_DISPLAY: Record<string, string> = {
  ctrl: "⌃",
  control: "⌃",
  alt: "⌥",
  option: "⌥",
  shift: "⇧",
  super: "⌘",
  meta: "⌘",
  cmd: "⌘",
  command: "⌘",
  win: "⌘",
  space: "Space",
  enter: "↩",
  return: "↩",
  tab: "⇥",
  arrowup: "↑",
  arrowdown: "↓",
  arrowleft: "←",
  arrowright: "→",
  backquote: "`",
  minus: "-",
  equal: "=",
  bracketleft: "[",
  bracketright: "]",
  backslash: "\\",
  semicolon: ";",
  quote: "'",
  comma: ",",
  period: ".",
  slash: "/",
};

/**
 * Formats canonical hotkey strings (e.g. `"Alt+Shift+A"`) for display.
 * On macOS renders native glyphs (`⌥⇧A`, `⌃⌥⇧⌘Space`); on Windows/Linux preserves canonical text.
 */
export function formatHotkeyDisplay(raw: string, mac = isMacOS()): string {
  const trimmed = raw.trim();
  if (!trimmed || !mac) return trimmed;
  const tokens = trimmed
    .split("+")
    .map((t) => t.trim())
    .filter(Boolean);
  if (tokens.length === 0) return "";
  return tokens
    .map((tok) => MAC_KEY_DISPLAY[tok.toLowerCase()] ?? tok)
    .join("");
}

export function traySurfaceLabel(mac = isMacOS()): string {
  return mac ? "菜单栏" : "系统托盘";
}

export function modifierKeysHint(mac = isMacOS()): string {
  return mac
    ? "⌥ Option / ⌃ Ctrl / ⇧ Shift / ⌘ Cmd"
    : "Alt / Ctrl / Shift / Win";
}

export function fullscreenHotkeyHint(mac = isMacOS()): string {
  return mac ? "⌃⌘F" : "F11";
}

export function vaultBackendLabel(backend?: string, mac = isMacOS()): string {
  if (backend === "macos_keychain" || (!backend && mac)) {
    return "macOS 钥匙串";
  }
  if (backend === "windows_credential_manager") {
    return "Windows 凭据库";
  }
  return "系统凭据库";
}
