import {
  useEffect,
  useRef,
  useState,
  type KeyboardEvent as ReactKeyboardEvent,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { agentKey, type AppSettings, type DetectReport } from "../../types";
import { HudTooltip } from "../HudTooltip";
import { formatHotkeyDisplay, modifierKeysHint } from "../../utils/platform";

export type SettingsNotice = { text: string; isError?: boolean };

export type UpdateSettingFn = (patch: Partial<AppSettings>) => Promise<void>;

export function envParam(env: DetectReport["environment"]): string | null {
  if (env.type === "wsl" && env.distro) {
    return `wsl:${env.distro}`;
  }
  return null;
}

export function reportRowKey(rep: DetectReport): string {
  return `${agentKey(rep.agent)}@${envParam(rep.environment) ?? "native"}`;
}

export const DEFAULT_HOTKEYS = {
  hotkey_toggle_drawer: "Alt+Shift+A",
  hotkey_instant_jump: "Alt+Shift+J",
  hotkey_toggle_pill: "Alt+Shift+P",
} as const;

export function mapDomCodeToCanonicalKey(
  code: string,
  key: string,
): string | null {
  if (code.startsWith("Key") && code.length === 4) {
    return code.slice(3).toUpperCase();
  }
  if (code.startsWith("Digit") && code.length === 6) {
    return code.slice(5);
  }
  if (/^F([1-9]|1[0-2])$/.test(code)) {
    return code;
  }
  const directMap: Record<string, string> = {
    Space: "Space",
    Tab: "Tab",
    Enter: "Enter",
    Home: "Home",
    End: "End",
    PageUp: "PageUp",
    PageDown: "PageDown",
    Insert: "Insert",
    ArrowUp: "ArrowUp",
    ArrowDown: "ArrowDown",
    ArrowLeft: "ArrowLeft",
    ArrowRight: "ArrowRight",
    Backquote: "Backquote",
    Minus: "Minus",
    Equal: "Equal",
    BracketLeft: "BracketLeft",
    BracketRight: "BracketRight",
    Backslash: "Backslash",
    Semicolon: "Semicolon",
    Quote: "Quote",
    Comma: "Comma",
    Period: "Period",
    Slash: "Slash",
  };
  if (directMap[code]) {
    return directMap[code];
  }
  if (key.length === 1 && /[a-zA-Z0-9]/.test(key)) {
    return key.toUpperCase();
  }
  return null;
}

export function HotkeyRecorder({
  value,
  onCommit,
  onInvalidHint,
  label,
}: {
  value: string;
  onCommit: (next: string) => void;
  onInvalidHint: (msg: string) => void;
  label: string;
}) {
  const [recording, setRecording] = useState(false);
  const sentRecordingRef = useRef(false);

  // Suspend global hotkeys in OS while recording so existing bindings (e.g. Alt+Shift+A/J/P)
  // are captured cleanly instead of hiding the drawer or jumping windows (AUD-07).
  useEffect(() => {
    if (recording && !sentRecordingRef.current) {
      sentRecordingRef.current = true;
      void invoke("cmd_set_hotkey_recording", { recording: true }).catch(
        () => {},
      );
    } else if (!recording && sentRecordingRef.current) {
      sentRecordingRef.current = false;
      void invoke("cmd_set_hotkey_recording", { recording: false }).catch(
        () => {},
      );
    }
  }, [recording]);

  useEffect(() => {
    return () => {
      if (sentRecordingRef.current) {
        sentRecordingRef.current = false;
        void invoke("cmd_set_hotkey_recording", { recording: false }).catch(
          () => {},
        );
      }
    };
  }, []);

  const handleKeyDown = (e: ReactKeyboardEvent<HTMLButtonElement>) => {
    if (!recording) return;
    e.preventDefault();
    e.stopPropagation();

    if (e.key === "Escape") {
      setRecording(false);
      return;
    }

    if (
      (e.key === "Backspace" || e.key === "Delete") &&
      !e.ctrlKey &&
      !e.altKey &&
      !e.shiftKey &&
      !e.metaKey
    ) {
      setRecording(false);
      onCommit("");
      return;
    }

    if (
      e.key === "Control" ||
      e.key === "Shift" ||
      e.key === "Alt" ||
      e.key === "Meta"
    ) {
      return;
    }

    if (!e.ctrlKey && !e.altKey && !e.shiftKey && !e.metaKey) {
      onInvalidHint(`全局快捷键需至少配合一个修饰键 (${modifierKeysHint()})`);
      return;
    }

    const mainKey = mapDomCodeToCanonicalKey(e.code, e.key);
    if (!mainKey) {
      onInvalidHint(
        `暂不支持该按键 (${e.code || e.key})，请换用字母、数字或功能键`,
      );
      return;
    }

    const mods: string[] = [];
    if (e.ctrlKey) mods.push("Ctrl");
    if (e.altKey) mods.push("Alt");
    if (e.shiftKey) mods.push("Shift");
    if (e.metaKey) mods.push("Super");

    const combo = `${mods.join("+")}+${mainKey}`;
    setRecording(false);
    onCommit(combo);
  };

  return (
    <HudTooltip
      content={
        recording
          ? "按下组合键完成设置；按 Backspace 停用；按 Esc 取消"
          : "点击录制自定义快捷键（录制时按 Backspace 可停用）"
      }
      placement="top"
    >
      <button
        type="button"
        data-hotkey-recorder={recording ? "true" : undefined}
        onClick={() => setRecording((r) => !r)}
        onBlur={() => setRecording(false)}
        onKeyDown={handleKeyDown}
        aria-label={`录制快捷键: ${label}`}
        className="font-mono-tabular text-hud-xs h-7 min-w-[116px] cursor-pointer rounded px-2.5 transition-colors outline-none"
        style={
          recording
            ? {
                background: "var(--accent-soft)",
                border: "1px solid var(--accent)",
                color: "var(--accent)",
              }
            : {
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: value ? "var(--ink)" : "var(--ink-3)",
              }
        }
      >
        {recording ? "按下组合键..." : value ? formatHotkeyDisplay(value) : "已停用"}
      </button>
    </HudTooltip>
  );
}

export function ToggleSwitch({
  checked,
  onChange,
  label,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      onClick={() => onChange(!checked)}
      className="relative h-4.5 w-8 shrink-0 cursor-pointer rounded-full transition-colors"
      style={{
        background: checked ? "var(--st-running)" : "var(--hover)",
        border: `1px solid ${checked ? "var(--st-running-border)" : "var(--hairline)"}`,
      }}
    >
      <span
        className="block h-3 w-3 rounded-full transition-transform duration-150"
        style={{
          background: "#ffffff",
          transform: checked ? "translateX(15px)" : "translateX(2px)",
        }}
      />
    </button>
  );
}
