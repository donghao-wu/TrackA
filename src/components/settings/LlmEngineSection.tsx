import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { AppSettings, LlmKeyStatus, LlmTestResult } from "../../types";
import { SlidingSegmented } from "../SlidingTabs";
import { vaultBackendLabel } from "../../utils/platform";
import {
  ToggleSwitch,
  type SettingsNotice,
  type UpdateSettingFn,
} from "./SettingsPrimitives";

export function LlmEngineSection({
  settings,
  updateSetting,
  setNotice,
}: {
  settings: AppSettings;
  updateSetting: UpdateSettingFn;
  setNotice: (notice: SettingsNotice | null) => void;
}) {
  const [llmKeyStatus, setLlmKeyStatus] = useState<LlmKeyStatus>({
    configured: false,
    masked_hint: null,
    backend: "",
  });
  const [apiKeyDraft, setApiKeyDraft] = useState("");
  const [baseUrlDraft, setBaseUrlDraft] = useState(settings.llm_base_url || "");
  const [modelDraft, setModelDraft] = useState(settings.llm_model || "");
  const [testingLlm, setTestingLlm] = useState(false);
  const [llmTestResult, setLlmTestResult] = useState<LlmTestResult | null>(
    null,
  );

  useEffect(() => {
    setBaseUrlDraft(settings.llm_base_url || "");
    setModelDraft(settings.llm_model || "");
  }, [settings.llm_base_url, settings.llm_model]);

  useEffect(() => {
    void invoke<LlmKeyStatus>("cmd_get_llm_key_status")
      .then((st) => {
        if (st) setLlmKeyStatus(st);
      })
      .catch(() => {});
  }, []);

  const handleSaveApiKey = async () => {
    const trimmed = apiKeyDraft.trim();
    if (!trimmed) return;
    try {
      const st = await invoke<LlmKeyStatus>("cmd_set_llm_api_key", {
        apiKey: trimmed,
      });
      setLlmKeyStatus(st);
      setApiKeyDraft("");
      setNotice({
        text: `API Key 已加密写入${vaultBackendLabel(st.backend)}（零明文落盘）`,
      });
    } catch (err) {
      setNotice({ text: `写入凭据库失败: ${String(err)}`, isError: true });
    }
  };

  const handleClearApiKey = async () => {
    try {
      const st = await invoke<LlmKeyStatus>("cmd_clear_llm_api_key");
      setLlmKeyStatus(st);
      setNotice({
        text: `已从${vaultBackendLabel(st.backend)}彻底抹除 API Key`,
      });
    } catch (err) {
      setNotice({ text: `清除失败: ${String(err)}`, isError: true });
    }
  };

  const handleTestLlm = async () => {
    if (testingLlm) return;
    setTestingLlm(true);
    setLlmTestResult(null);
    try {
      // Persist any pending URL/model text drafts first
      if (
        baseUrlDraft.trim() !== (settings.llm_base_url || "") ||
        modelDraft.trim() !== (settings.llm_model || "")
      ) {
        await updateSetting({
          llm_base_url: baseUrlDraft.trim(),
          llm_model: modelDraft.trim(),
        });
      }
      const res = await invoke<LlmTestResult>("cmd_test_llm_connection");
      setLlmTestResult(res);
    } catch (err) {
      setLlmTestResult({
        ok: false,
        latency_ms: 0,
        message: String(err),
        model: null,
      });
    } finally {
      setTestingLlm(false);
    }
  };

  return (
    <section
      className="space-y-2.5 px-4 py-3.5"
      style={{ borderBottom: "1px solid var(--hairline)" }}
    >
      <div className="flex items-center justify-between">
        <h2
          className="text-hud-xs font-medium tracking-wide"
          style={{ color: "var(--ink-3)" }}
        >
          智能摘要引擎
        </h2>
        <span
          className="font-mono-tabular text-hud-2xs"
          style={{
            color:
              settings.llm_mode && settings.llm_mode !== "off"
                ? "var(--st-done)"
                : "var(--ink-3)",
          }}
        >
          {settings.llm_mode === "cloud_api"
            ? "BYOK HTTPS"
            : settings.llm_mode === "local_ollama"
              ? "127.0.0.1"
              : settings.llm_mode === "local_cli"
                ? "CLI 复用"
                : "零外网关闭"}
        </span>
      </div>

      {/* 4-Way Mode Selector (SlidingSegmented) */}
      <SlidingSegmented<string>
        value={settings.llm_mode || "off"}
        onChange={(modeKey) => {
          setLlmTestResult(null);
          void updateSetting({ llm_mode: modeKey });
        }}
        items={[
          { id: "off", label: "关闭" },
          { id: "cloud_api", label: "云端 API" },
          { id: "local_ollama", label: "Ollama" },
          { id: "local_cli", label: "本机 CLI" },
        ]}
      />

      {(settings.llm_mode || "off") === "off" && (
        <p
          className="text-hud-xs leading-relaxed"
          style={{ color: "var(--ink-3)" }}
        >
          默认关闭（零外网请求）。开启后将在状态切换时自动脱敏提炼三行记忆锚点，并支持上下文接力压缩。
        </p>
      )}

      {settings.llm_mode === "cloud_api" && (
        <div className="space-y-2">
          <div className="flex items-center justify-between gap-2">
            <span
              className="text-hud-xs shrink-0"
              style={{ color: "var(--ink-2)" }}
            >
              协议格式
            </span>
            <div className="flex gap-1.5">
              {(
                [
                  ["openai", "OpenAI 兼容"],
                  ["anthropic", "Anthropic"],
                  ["gemini", "Gemini"],
                ] as [string, string][]
              ).map(([fmt, label]) => {
                const active =
                  (settings.llm_provider_format || "openai") === fmt;
                return (
                  <button
                    key={fmt}
                    type="button"
                    onClick={() =>
                      void updateSetting({ llm_provider_format: fmt })
                    }
                    className="hud-chip text-hud-xs h-6.5 cursor-pointer rounded px-2.5"
                    style={{
                      background: active
                        ? "var(--accent-soft)"
                        : "var(--well)",
                      border: `1px solid ${active ? "var(--accent-border)" : "var(--hairline)"}`,
                      color: active ? "var(--ink)" : "var(--ink-2)",
                    }}
                  >
                    {label}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="grid grid-cols-2 gap-1.5">
            <input
              type="text"
              value={baseUrlDraft}
              onChange={(e) => setBaseUrlDraft(e.target.value)}
              onBlur={() => {
                if (baseUrlDraft.trim() !== (settings.llm_base_url || "")) {
                  void updateSetting({ llm_base_url: baseUrlDraft.trim() });
                }
              }}
              placeholder="HTTPS Base URL（留空默认）"
              aria-label="模型 HTTPS Base URL"
              className="font-mono-tabular text-hud-xs h-8 rounded px-2.5 outline-none"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink)",
              }}
            />
            <input
              type="text"
              value={modelDraft}
              onChange={(e) => setModelDraft(e.target.value)}
              onBlur={() => {
                if (modelDraft.trim() !== (settings.llm_model || "")) {
                  void updateSetting({ llm_model: modelDraft.trim() });
                }
              }}
              placeholder="模型名（如 gpt-4.1-mini）"
              aria-label="模型名称"
              className="font-mono-tabular text-hud-xs h-8 rounded px-2.5 outline-none"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink)",
              }}
            />
          </div>

          {/* Write-only OS Credential Vault Key Row */}
          <div className="space-y-1">
            {llmKeyStatus.configured ? (
              <div
                className="text-hud-xs flex items-center justify-between gap-2 rounded px-2.5 py-1.5"
                style={{
                  background: "var(--well)",
                  border: "1px solid var(--hairline)",
                }}
              >
                <span
                  className="font-mono-tabular truncate"
                  style={{ color: "var(--st-done)" }}
                >
                  {vaultBackendLabel(llmKeyStatus.backend)}已存:{" "}
                  {llmKeyStatus.masked_hint ?? "••••"}
                </span>
                <button
                  type="button"
                  onClick={() => void handleClearApiKey()}
                  className="text-hud-xs shrink-0 cursor-pointer transition-opacity hover:opacity-80"
                  style={{ color: "var(--st-error)" }}
                >
                  抹除 Key
                </button>
              </div>
            ) : (
              <div className="flex items-center gap-1.5">
                <input
                  type="password"
                  value={apiKeyDraft}
                  onChange={(e) => setApiKeyDraft(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault();
                      void handleSaveApiKey();
                    }
                  }}
                  placeholder={`输入 API Key（直存${vaultBackendLabel(llmKeyStatus.backend)}）`}
                  aria-label="API Key"
                  className="font-mono-tabular text-hud-xs h-8 min-w-0 flex-1 rounded px-2.5 outline-none"
                  style={{
                    background: "var(--well)",
                    border: "1px solid var(--hairline)",
                    color: "var(--ink)",
                  }}
                />
                <button
                  type="button"
                  disabled={!apiKeyDraft.trim()}
                  onClick={() => void handleSaveApiKey()}
                  className="text-hud-xs h-8 shrink-0 cursor-pointer rounded px-2.5 font-medium transition-opacity hover:opacity-90 disabled:opacity-40"
                  style={{
                    background: "var(--accent-soft)",
                    border: "1px solid var(--accent-border)",
                    color: "var(--accent)",
                  }}
                >
                  存入凭据库
                </button>
              </div>
            )}
          </div>
        </div>
      )}

      {settings.llm_mode === "local_ollama" && (
        <div className="space-y-1.5">
          <div className="grid grid-cols-2 gap-1.5">
            <input
              type="text"
              value={baseUrlDraft}
              onChange={(e) => setBaseUrlDraft(e.target.value)}
              onBlur={() => {
                if (baseUrlDraft.trim() !== (settings.llm_base_url || "")) {
                  void updateSetting({ llm_base_url: baseUrlDraft.trim() });
                }
              }}
              placeholder="http://127.0.0.1:11434/v1"
              aria-label="本地 Ollama 地址"
              className="font-mono-tabular text-hud-xs h-8 rounded px-2.5 outline-none"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink)",
              }}
            />
            <input
              type="text"
              value={modelDraft}
              onChange={(e) => setModelDraft(e.target.value)}
              onBlur={() => {
                if (modelDraft.trim() !== (settings.llm_model || "")) {
                  void updateSetting({ llm_model: modelDraft.trim() });
                }
              }}
              placeholder="qwen2.5:7b"
              aria-label="本地模型名"
              className="font-mono-tabular text-hud-xs h-8 rounded px-2.5 outline-none"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink)",
              }}
            />
          </div>
          <p className="text-hud-2xs" style={{ color: "var(--ink-3)" }}>
            仅允许 127.0.0.1 / [::1] 回环 Socket，兼容 Ollama 与 LM
            Studio，数据绝不出机。
          </p>
        </div>
      )}

      {settings.llm_mode === "local_cli" && (
        <div className="space-y-1.5">
          <div className="flex items-center justify-between gap-2">
            <span className="text-hud-xs" style={{ color: "var(--ink-2)" }}>
              复用本机 CLI
            </span>
            <div className="flex gap-1.5">
              {(
                [
                  ["claude", "Claude Code"],
                  ["gemini", "Gemini CLI"],
                ] as [string, string][]
              ).map(([toolKey, label]) => {
                const active = (settings.llm_cli_tool || "claude") === toolKey;
                return (
                  <button
                    key={toolKey}
                    type="button"
                    onClick={() => void updateSetting({ llm_cli_tool: toolKey })}
                    className="hud-chip text-hud-xs h-6.5 cursor-pointer rounded px-2.5"
                    style={{
                      background: active
                        ? "var(--accent-soft)"
                        : "var(--well)",
                      border: `1px solid ${active ? "var(--accent-border)" : "var(--hairline)"}`,
                      color: active ? "var(--ink)" : "var(--ink-2)",
                    }}
                  >
                    {label}
                  </button>
                );
              })}
            </div>
          </div>
          <p className="text-hud-2xs" style={{ color: "var(--ink-3)" }}>
            零额外 API 费；子进程强制注入 TRACKA_INTERNAL=1 彻底隔绝 Hook 递归。
          </p>
        </div>
      )}

      {(settings.llm_mode || "off") !== "off" && (
        <div className="space-y-1.5 pt-0.5">
          <div className="flex items-center justify-between gap-2">
            <div className="flex items-center gap-2">
              <ToggleSwitch
                checked={settings.llm_auto_summarize !== false}
                onChange={(v) => void updateSetting({ llm_auto_summarize: v })}
                label="状态切换自动提炼记忆锚点"
              />
              <span className="text-hud-xs" style={{ color: "var(--ink-2)" }}>
                状态切换自动提炼
              </span>
            </div>
            <button
              type="button"
              disabled={testingLlm}
              onClick={() => void handleTestLlm()}
              className="hud-btn text-hud-xs h-7 cursor-pointer rounded px-2.5 disabled:opacity-45"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink)",
              }}
            >
              {testingLlm ? "探测中..." : "测试连接"}
            </button>
          </div>
          {llmTestResult && (
            <p
              className="font-mono-tabular text-hud-xs"
              style={{
                color: llmTestResult.ok ? "var(--st-done)" : "var(--st-error)",
              }}
            >
              {llmTestResult.ok
                ? `${llmTestResult.message} · ${llmTestResult.latency_ms}ms`
                : llmTestResult.message}
            </p>
          )}
        </div>
      )}
    </section>
  );
}
