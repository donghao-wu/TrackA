import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  MobileBridgeStatus,
  MobilePairingCode,
  MobileSecretStatus,
  MobileTestResult,
} from "../../types";
import { HudTooltip } from "../HudTooltip";
import { SlidingSegmented } from "../SlidingTabs";
import { vaultBackendLabel } from "../../utils/platform";
import {
  ToggleSwitch,
  type SettingsNotice,
  type UpdateSettingFn,
} from "./SettingsPrimitives";

const AFK_PRESET_MINS = [1, 2, 5, 10];

function feishuStateMeta(state: string): { label: string; color: string } {
  switch (state) {
    case "connected":
      return { label: "长连接在线", color: "var(--st-done)" };
    case "connecting":
      return { label: "正在连接", color: "var(--st-run)" };
    case "reconnecting":
      return { label: "重连中", color: "var(--st-wait)" };
    case "error":
      return { label: "连接异常", color: "var(--st-error)" };
    case "disconnected":
      return { label: "已断开", color: "var(--ink-3)" };
    default:
      return { label: "未启用", color: "var(--ink-3)" };
  }
}

function maskOpenId(id: string): string {
  const trimmed = id.trim();
  if (trimmed.length <= 12) return trimmed;
  return `${trimmed.slice(0, 6)}...${trimmed.slice(-4)}`;
}

export function MobileBridgeSettingsSection({
  settings,
  updateSetting,
  onSettingsChange,
  setNotice,
}: {
  settings: AppSettings;
  updateSetting: UpdateSettingFn;
  onSettingsChange: (next: AppSettings) => void;
  setNotice: (notice: SettingsNotice | null) => void;
}) {
  const [status, setStatus] = useState<MobileBridgeStatus | null>(null);
  const [secrets, setSecrets] = useState<MobileSecretStatus>({
    feishu_configured: false,
    feishu_masked_hint: null,
    webhook_configured: false,
    webhook_masked_hint: null,
    backend: "",
  });

  const [feishuAppIdDraft, setFeishuAppIdDraft] = useState(
    settings.mobile_feishu_app_id || "",
  );
  const [feishuSecretDraft, setFeishuSecretDraft] = useState("");
  const [wxUidDraft, setWxUidDraft] = useState(
    settings.mobile_wxpusher_uid || "",
  );
  const [webhookUrlDraft, setWebhookUrlDraft] = useState(
    settings.mobile_custom_webhook_url || "",
  );
  const [webhookSecretDraft, setWebhookSecretDraft] = useState("");
  const [pairingCode, setPairingCode] = useState<MobilePairingCode | null>(
    null,
  );
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [showGuide, setShowGuide] = useState(false);

  const [testingChannel, setTestingChannel] = useState<string | null>(null);
  const [feishuTestRes, setFeishuTestRes] = useState<MobileTestResult | null>(
    null,
  );
  const [webhookTestRes, setWebhookTestRes] = useState<MobileTestResult | null>(
    null,
  );

  useEffect(() => {
    setFeishuAppIdDraft(settings.mobile_feishu_app_id || "");
  }, [settings.mobile_feishu_app_id]);

  useEffect(() => {
    setWxUidDraft(settings.mobile_wxpusher_uid || "");
  }, [settings.mobile_wxpusher_uid]);

  useEffect(() => {
    setWebhookUrlDraft(settings.mobile_custom_webhook_url || "");
  }, [settings.mobile_custom_webhook_url]);

  const refreshStatusAndSecrets = useCallback(async () => {
    try {
      const [st, sec] = await Promise.all([
        invoke<MobileBridgeStatus>("cmd_get_mobile_status"),
        invoke<MobileSecretStatus>("cmd_get_mobile_secret_status"),
      ]);
      if (st) {
        setStatus(st);
        if (st.active_pairing_code) {
          setPairingCode(st.active_pairing_code);
        } else if (st.feishu_bound_user) {
          setPairingCode(null);
        }
        // Sync freshly bound Feishu owner from backend if paired on mobile
        if (
          (st.feishu_bound_user || null) !==
          (settings.mobile_feishu_bound_open_id || null)
        ) {
          const fresh = await invoke<AppSettings>("cmd_get_settings");
          if (fresh) onSettingsChange(fresh);
        }
      }
      if (sec) setSecrets(sec);
    } catch {
      // Ignore transient IPC errors
    }
  }, [onSettingsChange, settings.mobile_feishu_bound_open_id]);

  useEffect(() => {
    void refreshStatusAndSecrets();
  }, [
    refreshStatusAndSecrets,
    settings.mobile_bridge_enabled,
    settings.mobile_feishu_enabled,
    settings.mobile_webhook_kind,
  ]);

  useEffect(() => {
    if (!settings.mobile_bridge_enabled) return;
    const timer = window.setInterval(() => {
      setNowMs(Date.now());
      void refreshStatusAndSecrets();
    }, 3000);
    return () => window.clearInterval(timer);
  }, [settings.mobile_bridge_enabled, refreshStatusAndSecrets]);

  useEffect(() => {
    if (!pairingCode) return;
    const tick = window.setInterval(() => {
      const t = Date.now();
      setNowMs(t);
      if (t >= pairingCode.expires_at_ms) {
        setPairingCode(null);
      }
    }, 1000);
    return () => window.clearInterval(tick);
  }, [pairingCode]);

  const handleSaveSecret = async (slot: "feishu" | "webhook") => {
    const draft = slot === "feishu" ? feishuSecretDraft : webhookSecretDraft;
    const trimmed = draft.trim();
    if (!trimmed) return;
    try {
      const st = await invoke<MobileSecretStatus>("cmd_set_mobile_secret", {
        slot,
        secret: trimmed,
      });
      setSecrets(st);
      if (slot === "feishu") {
        setFeishuSecretDraft("");
      } else {
        setWebhookSecretDraft("");
      }
      setNotice({
        text: `密钥已加密写入${vaultBackendLabel(st.backend)}（零明文落盘）`,
      });
      void refreshStatusAndSecrets();
    } catch (err) {
      setNotice({ text: `写入系统凭据库失败: ${String(err)}`, isError: true });
    }
  };

  const handleClearSecret = async (slot: "feishu" | "webhook") => {
    try {
      const st = await invoke<MobileSecretStatus>("cmd_clear_mobile_secret", {
        slot,
      });
      setSecrets(st);
      setNotice({
        text: `已从${vaultBackendLabel(st.backend)}清除移动端密钥`,
      });
      void refreshStatusAndSecrets();
    } catch (err) {
      setNotice({ text: `清除凭据失败: ${String(err)}`, isError: true });
    }
  };

  const handleGeneratePairing = async () => {
    try {
      if (feishuAppIdDraft.trim() !== (settings.mobile_feishu_app_id || "")) {
        await updateSetting({ mobile_feishu_app_id: feishuAppIdDraft.trim() });
      }
      const code = await invoke<MobilePairingCode>(
        "cmd_generate_mobile_pairing_code",
      );
      setPairingCode(code);
      setNowMs(Date.now());
      setNotice({
        text: `已生成 6 位配对码 ${code.code}（5 分钟有效），请在飞书向机器人发送 /bind ${code.code}`,
      });
    } catch (err) {
      setNotice({ text: `生成配对码失败: ${String(err)}`, isError: true });
    }
  };

  const handleCopyBindCmd = async (code: string) => {
    try {
      await invoke("cmd_copy_to_clipboard", { text: `/bind ${code}` });
      setNotice({ text: `已复制指令 /bind ${code}` });
    } catch {
      // Ignore clipboard failure
    }
  };

  const handleUnbindFeishu = async () => {
    try {
      const saved = await invoke<AppSettings>("cmd_unbind_mobile_feishu");
      onSettingsChange(saved);
      setNotice({ text: "已解除当前飞书本人账号绑定" });
      void refreshStatusAndSecrets();
    } catch (err) {
      setNotice({ text: `解绑失败: ${String(err)}`, isError: true });
    }
  };

  const handleTestPush = async (channel: "feishu" | "webhook") => {
    if (testingChannel) return;
    setTestingChannel(channel);
    if (channel === "feishu") {
      setFeishuTestRes(null);
    } else {
      setWebhookTestRes(null);
    }
    try {
      const patch: Partial<AppSettings> = {};
      if (feishuAppIdDraft.trim() !== (settings.mobile_feishu_app_id || "")) {
        patch.mobile_feishu_app_id = feishuAppIdDraft.trim();
      }
      if (wxUidDraft.trim() !== (settings.mobile_wxpusher_uid || "")) {
        patch.mobile_wxpusher_uid = wxUidDraft.trim();
      }
      if (
        webhookUrlDraft.trim() !== (settings.mobile_custom_webhook_url || "")
      ) {
        patch.mobile_custom_webhook_url = webhookUrlDraft.trim();
      }
      if (Object.keys(patch).length > 0) {
        await updateSetting(patch);
      }
      const res = await invoke<MobileTestResult>("cmd_test_mobile_push", {
        channel,
      });
      if (channel === "feishu") {
        setFeishuTestRes(res);
      } else {
        setWebhookTestRes(res);
      }
      void refreshStatusAndSecrets();
    } catch (err) {
      const fail: MobileTestResult = {
        ok: false,
        channel,
        latency_ms: 0,
        message: String(err),
      };
      if (channel === "feishu") {
        setFeishuTestRes(fail);
      } else {
        setWebhookTestRes(fail);
      }
    } finally {
      setTestingChannel(null);
    }
  };

  const enabled = Boolean(settings.mobile_bridge_enabled);
  const pushPolicy = settings.mobile_push_policy || "always";
  const webhookKind = settings.mobile_webhook_kind || "off";
  const feishuMeta = feishuStateMeta(status?.feishu_state || "disabled");
  const pairingRemainingSecs = pairingCode
    ? Math.max(0, Math.ceil((pairingCode.expires_at_ms - nowMs) / 1000))
    : 0;

  return (
    <section
      className="space-y-3 px-4 py-3.5"
      style={{ borderBottom: "1px solid var(--hairline)" }}
    >
      <div className="flex items-center justify-between gap-2">
        <h2
          className="text-hud-xs font-medium tracking-wide"
          style={{ color: "var(--ink-3)" }}
        >
          移动端双向通信
        </h2>
        <span
          className="font-mono-tabular text-hud-2xs"
          style={{
            color: !enabled
              ? "var(--ink-3)"
              : settings.mobile_feishu_enabled
                ? feishuMeta.color
                : webhookKind !== "off"
                  ? "var(--st-done)"
                  : "var(--st-wait)",
          }}
        >
          {!enabled
            ? "零外网关闭"
            : settings.mobile_feishu_enabled
              ? `飞书 · ${feishuMeta.label}`
              : webhookKind !== "off"
                ? "单向推送就绪"
                : "待配置通道"}
        </span>
      </div>

      {/* Master Toggle */}
      <div className="flex items-center justify-between gap-2">
        <HudTooltip
          content="开启后可通过飞书官方 WebSocket 长连接双向审批与回复，或通过个人微信/Webhook 接收移动端提醒；无需公网 IP"
          placement="top"
        >
          <div className="min-w-0">
            <span className="text-hud-sm block" style={{ color: "var(--ink)" }}>
              启用移动端联动通道
            </span>
            <span
              className="text-hud-2xs block"
              style={{ color: "var(--ink-3)" }}
            >
              全密钥存系统凭据库 · 默认关闭零外网请求
            </span>
          </div>
        </HudTooltip>
        <ToggleSwitch
          checked={enabled}
          onChange={(v) => void updateSetting({ mobile_bridge_enabled: v })}
          label="启用移动端双向通信"
        />
      </div>

      {!enabled ? (
        <p
          className="text-hud-xs leading-relaxed"
          style={{ color: "var(--ink-3)" }}
        >
          离开工位时可在飞书直接查看进度、读取近期对话上下文、点击卡片审批（含高危二次弹窗）或引用回复；也可接入个人微信单向提醒。
        </p>
      ) : (
        <div className="space-y-3">
          {/* Push Policy (AFK Mode is Manual Opt-In) */}
          <div className="space-y-1.5">
            <div className="flex items-center justify-between">
              <span className="text-hud-xs" style={{ color: "var(--ink-2)" }}>
                推送时机策略
              </span>
              {pushPolicy === "afk_only" && status && (
                <span
                  className="font-mono-tabular text-hud-2xs"
                  style={{ color: "var(--ink-3)" }}
                >
                  当前无操作 {status.user_idle_secs}s
                </span>
              )}
            </div>
            <SlidingSegmented<string>
              value={pushPolicy}
              onChange={(val) =>
                void updateSetting({ mobile_push_policy: val })
              }
              items={[
                { id: "always", label: "实时同步" },
                { id: "afk_only", label: "仅离桌 AFK" },
                { id: "manual_only", label: "仅被动查询" },
              ]}
            />
            {pushPolicy === "afk_only" && (
              <div className="flex items-center justify-between gap-2 pt-0.5">
                <span
                  className="text-hud-2xs"
                  style={{ color: "var(--ink-3)" }}
                >
                  键鼠静止阈值（手动离桌模式）
                </span>
                <div className="flex items-center gap-1">
                  {AFK_PRESET_MINS.map((m) => {
                    const active = (settings.mobile_afk_idle_mins || 3) === m;
                    return (
                      <button
                        key={m}
                        type="button"
                        onClick={() =>
                          void updateSetting({ mobile_afk_idle_mins: m })
                        }
                        className="font-mono-tabular text-hud-2xs h-6 cursor-pointer rounded px-2"
                        style={{
                          background: active
                            ? "var(--accent-soft)"
                            : "var(--well)",
                          border: `1px solid ${active ? "var(--accent-border)" : "var(--hairline)"}`,
                          color: active ? "var(--ink)" : "var(--ink-3)",
                        }}
                      >
                        {m}m
                      </button>
                    );
                  })}
                </div>
              </div>
            )}
          </div>

          <div className="flex items-center justify-between gap-2">
            <span className="text-hud-xs" style={{ color: "var(--ink-2)" }}>
              任务完成时也推送移动端
            </span>
            <ToggleSwitch
              checked={Boolean(settings.mobile_notify_completed)}
              onChange={(v) =>
                void updateSetting({ mobile_notify_completed: v })
              }
              label="任务完成也推送移动端"
            />
          </div>

          {/* Channel A: Feishu / Lark Official WebSocket Two-Way Bridge */}
          <div
            className="space-y-2.5 rounded-md p-2.5"
            style={{
              background: "var(--well)",
              border: "1px solid var(--hairline)",
            }}
          >
            <div className="flex items-center justify-between gap-2">
              <div className="min-w-0">
                <div className="flex items-center gap-1.5">
                  <span
                    className={`led-dot ${
                      status?.feishu_state === "connected"
                        ? "led-done"
                        : status?.feishu_state === "error"
                          ? "led-error"
                          : settings.mobile_feishu_enabled
                            ? "led-wait"
                            : "led-idle"
                    }`}
                  />
                  <span
                    className="text-hud-xs font-medium"
                    style={{ color: "var(--ink)" }}
                  >
                    飞书 / Lark 双向长连接
                  </span>
                </div>
                <span
                  className="text-hud-2xs block"
                  style={{ color: "var(--ink-3)" }}
                >
                  官方 WebSocket · 零公网 IP · 审批卡片 + 引用回复
                </span>
              </div>
              <ToggleSwitch
                checked={Boolean(settings.mobile_feishu_enabled)}
                onChange={(v) =>
                  void updateSetting({ mobile_feishu_enabled: v })
                }
                label="启用飞书双向长连接"
              />
            </div>

            {settings.mobile_feishu_enabled && (
              <div className="space-y-2 pt-0.5">
                <div className="flex items-center justify-between gap-2">
                  <span
                    className="text-hud-2xs"
                    style={{ color: "var(--ink-3)" }}
                  >
                    开放平台区域
                  </span>
                  <div className="flex items-center gap-1.5">
                    {(
                      [
                        ["cn", "飞书国内"],
                        ["lark", "Lark 国际"],
                      ] as [string, string][]
                    ).map(([dom, label]) => {
                      const active =
                        (settings.mobile_feishu_domain || "cn") === dom;
                      return (
                        <button
                          key={dom}
                          type="button"
                          onClick={() =>
                            void updateSetting({ mobile_feishu_domain: dom })
                          }
                          className="text-hud-2xs h-6 cursor-pointer rounded px-2"
                          style={{
                            background: active
                              ? "var(--accent-soft)"
                              : "var(--surface)",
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

                {/* App ID */}
                <input
                  type="text"
                  value={feishuAppIdDraft}
                  onChange={(e) => setFeishuAppIdDraft(e.target.value)}
                  onBlur={() => {
                    if (
                      feishuAppIdDraft.trim() !==
                      (settings.mobile_feishu_app_id || "")
                    ) {
                      void updateSetting({
                        mobile_feishu_app_id: feishuAppIdDraft.trim(),
                      });
                    }
                  }}
                  placeholder="飞书 App ID（例如 cli_xxxxxxxx）"
                  aria-label="飞书 App ID"
                  className="font-mono-tabular text-hud-xs h-8 w-full rounded px-2.5 outline-none"
                  style={{
                    background: "var(--surface)",
                    border: "1px solid var(--hairline)",
                    color: "var(--ink)",
                  }}
                />

                {/* App Secret (Write-Only OS Vault) */}
                {secrets.feishu_configured ? (
                  <div
                    className="text-hud-xs flex items-center justify-between gap-2 rounded px-2.5 py-1.5"
                    style={{
                      background: "var(--surface)",
                      border: "1px solid var(--hairline)",
                    }}
                  >
                    <span
                      className="font-mono-tabular truncate"
                      style={{ color: "var(--st-done)" }}
                    >
                      App Secret 已入库: {secrets.feishu_masked_hint || "****"}
                    </span>
                    <button
                      type="button"
                      onClick={() => void handleClearSecret("feishu")}
                      className="text-hud-2xs shrink-0 cursor-pointer transition-opacity hover:opacity-80"
                      style={{ color: "var(--st-error)" }}
                    >
                      抹除
                    </button>
                  </div>
                ) : (
                  <div className="flex items-center gap-1.5">
                    <input
                      type="password"
                      value={feishuSecretDraft}
                      onChange={(e) => setFeishuSecretDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          e.preventDefault();
                          void handleSaveSecret("feishu");
                        }
                      }}
                      placeholder="粘贴飞书 App Secret（加密写入系统凭据库）"
                      aria-label="飞书 App Secret"
                      className="font-mono-tabular text-hud-xs h-8 min-w-0 flex-1 rounded px-2.5 outline-none"
                      style={{
                        background: "var(--surface)",
                        border: "1px solid var(--hairline)",
                        color: "var(--ink)",
                      }}
                    />
                    <button
                      type="button"
                      disabled={!feishuSecretDraft.trim()}
                      onClick={() => void handleSaveSecret("feishu")}
                      className="hud-btn text-hud-xs h-8 shrink-0 cursor-pointer rounded px-2.5 disabled:opacity-45"
                      style={{
                        background: "var(--accent-soft)",
                        border: "1px solid var(--accent-border)",
                        color: "var(--accent)",
                      }}
                    >
                      存入
                    </button>
                  </div>
                )}

                {/* Owner Pairing Row */}
                <div
                  className="space-y-1.5 rounded px-2.5 py-2"
                  style={{
                    background: "var(--surface)",
                    border: "1px solid var(--hairline)",
                  }}
                >
                  <div className="flex items-center justify-between gap-2">
                    <span
                      className="text-hud-xs"
                      style={{ color: "var(--ink-2)" }}
                    >
                      本人身份白名单
                    </span>
                    {settings.mobile_feishu_bound_open_id ? (
                      <div className="flex items-center gap-2">
                        <span
                          className="font-mono-tabular text-hud-2xs"
                          style={{ color: "var(--st-done)" }}
                        >
                          已绑定{" "}
                          {maskOpenId(settings.mobile_feishu_bound_open_id)}
                        </span>
                        <button
                          type="button"
                          onClick={() => void handleUnbindFeishu()}
                          className="text-hud-2xs cursor-pointer transition-opacity hover:opacity-80"
                          style={{ color: "var(--st-error)" }}
                        >
                          解绑
                        </button>
                      </div>
                    ) : (
                      <span
                        className="text-hud-2xs"
                        style={{ color: "var(--st-wait)" }}
                      >
                        尚未配对
                      </span>
                    )}
                  </div>

                  {pairingCode && pairingRemainingSecs > 0 ? (
                    <div className="flex items-center justify-between gap-2 pt-0.5">
                      <div className="min-w-0">
                        <div className="flex items-center gap-2">
                          <span
                            className="font-mono-tabular text-sm font-semibold tracking-widest"
                            style={{ color: "var(--accent)" }}
                          >
                            {pairingCode.code}
                          </span>
                          <span
                            className="font-mono-tabular text-hud-2xs"
                            style={{ color: "var(--ink-3)" }}
                          >
                            {pairingRemainingSecs}s 后失效
                          </span>
                        </div>
                        <span
                          className="text-hud-2xs block"
                          style={{ color: "var(--ink-3)" }}
                        >
                          在飞书私聊机器人发送{" "}
                          <code className="font-mono-tabular">
                            /bind {pairingCode.code}
                          </code>
                        </span>
                      </div>
                      <button
                        type="button"
                        onClick={() => void handleCopyBindCmd(pairingCode.code)}
                        className="text-hud-2xs h-6.5 shrink-0 cursor-pointer rounded px-2"
                        style={{
                          background: "var(--well)",
                          border: "1px solid var(--hairline)",
                          color: "var(--ink-2)",
                        }}
                      >
                        复制指令
                      </button>
                    </div>
                  ) : (
                    <div className="flex items-center justify-between gap-2">
                      <span
                        className="text-hud-2xs"
                        style={{ color: "var(--ink-3)" }}
                      >
                        {settings.mobile_feishu_bound_open_id
                          ? "仅响应已绑定本人的审批与回复指令"
                          : "生成 6 位配对码后在飞书发送 /bind 完成鉴权"}
                      </span>
                      <button
                        type="button"
                        onClick={() => void handleGeneratePairing()}
                        className="text-hud-2xs h-6.5 shrink-0 cursor-pointer rounded px-2.5 font-medium"
                        style={{
                          background: "var(--accent-soft)",
                          border: "1px solid var(--accent-border)",
                          color: "var(--accent)",
                        }}
                      >
                        {settings.mobile_feishu_bound_open_id
                          ? "重新配对"
                          : "生成配对码"}
                      </button>
                    </div>
                  )}
                </div>

                {/* Live Feishu Error */}
                {status?.feishu_last_error && (
                  <p
                    className="font-mono-tabular text-hud-2xs break-all"
                    style={{ color: "var(--st-error)" }}
                  >
                    {status.feishu_last_error}
                  </p>
                )}

                {/* Actions + Setup Guide Toggle */}
                <div className="flex items-center justify-between gap-2 pt-0.5">
                  <button
                    type="button"
                    onClick={() => setShowGuide((v) => !v)}
                    className="text-hud-2xs cursor-pointer transition-opacity hover:opacity-80"
                    style={{ color: "var(--ink-3)" }}
                  >
                    {showGuide ? "收起配置步骤" : "查看飞书机器人配置步骤"}
                  </button>
                  <button
                    type="button"
                    disabled={testingChannel !== null}
                    onClick={() => void handleTestPush("feishu")}
                    className="text-hud-xs h-7 cursor-pointer rounded px-2.5 transition-colors hover:bg-[var(--hover)] disabled:opacity-45"
                    style={{
                      background: "var(--surface)",
                      border: "1px solid var(--hairline)",
                      color: "var(--ink)",
                    }}
                  >
                    {testingChannel === "feishu" ? "测试中..." : "测试飞书通道"}
                  </button>
                </div>

                {feishuTestRes && (
                  <p
                    className="font-mono-tabular text-hud-2xs break-all"
                    style={{
                      color: feishuTestRes.ok
                        ? "var(--st-done)"
                        : "var(--st-error)",
                    }}
                  >
                    {feishuTestRes.message}
                    {feishuTestRes.latency_ms > 0
                      ? ` (${feishuTestRes.latency_ms}ms)`
                      : ""}
                  </p>
                )}

                {showGuide && (
                  <ol
                    className="text-hud-2xs list-decimal space-y-1 pl-4 leading-relaxed"
                    style={{ color: "var(--ink-3)" }}
                  >
                    <li>
                      在飞书开放平台创建企业自建应用，添加「机器人」能力并开通{" "}
                      <code className="font-mono-tabular">im:message</code>{" "}
                      权限。
                    </li>
                    <li>
                      在「事件与回调」选择「使用长连接接收事件」，订阅{" "}
                      <code className="font-mono-tabular">
                        im.message.receive_v1
                      </code>{" "}
                      与卡片回调{" "}
                      <code className="font-mono-tabular">
                        card.action.trigger
                      </code>
                      。
                    </li>
                    <li>
                      填入 App ID 与 App Secret，发布版本后等待上方状态变为
                      「长连接在线」。
                    </li>
                    <li>
                      点击「生成配对码」，在飞书私聊机器人发送{" "}
                      <code className="font-mono-tabular">/bind 6位码</code>{" "}
                      即完成本人绑定。
                    </li>
                  </ol>
                )}
              </div>
            )}
          </div>

          {/* Channel B: Personal WeChat (WxPusher / ServerChan) or Custom HTTPS Webhook */}
          <div
            className="space-y-2 rounded-md p-2.5"
            style={{
              background: "var(--well)",
              border: "1px solid var(--hairline)",
            }}
          >
            <div className="flex items-center justify-between gap-2">
              <span
                className="text-hud-xs font-medium"
                style={{ color: "var(--ink)" }}
              >
                个人微信 / 自定义 Webhook 轻推送
              </span>
              <span
                className="text-hud-2xs"
                style={{ color: "var(--ink-3)" }}
              >
                单向提醒
              </span>
            </div>

            <SlidingSegmented<string>
              value={webhookKind}
              onChange={(val) => {
                setWebhookTestRes(null);
                void updateSetting({ mobile_webhook_kind: val });
              }}
              items={[
                { id: "off", label: "关闭" },
                { id: "wxpusher", label: "WxPusher" },
                { id: "serverchan", label: "Server酱" },
                { id: "custom_webhook", label: "Webhook" },
              ]}
            />

            {webhookKind === "wxpusher" && (
              <input
                type="text"
                value={wxUidDraft}
                onChange={(e) => setWxUidDraft(e.target.value)}
                onBlur={() => {
                  if (
                    wxUidDraft.trim() !== (settings.mobile_wxpusher_uid || "")
                  ) {
                    void updateSetting({
                      mobile_wxpusher_uid: wxUidDraft.trim(),
                    });
                  }
                }}
                placeholder="WxPusher 接收者 UID（例如 UID_xxxxxxxx）"
                aria-label="WxPusher UID"
                className="font-mono-tabular text-hud-xs h-8 w-full rounded px-2.5 outline-none"
                style={{
                  background: "var(--surface)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink)",
                }}
              />
            )}

            {webhookKind === "custom_webhook" && (
              <input
                type="text"
                value={webhookUrlDraft}
                onChange={(e) => setWebhookUrlDraft(e.target.value)}
                onBlur={() => {
                  if (
                    webhookUrlDraft.trim() !==
                    (settings.mobile_custom_webhook_url || "")
                  ) {
                    void updateSetting({
                      mobile_custom_webhook_url: webhookUrlDraft.trim(),
                    });
                  }
                }}
                placeholder="HTTPS Webhook URL（强制 https:// 且内置 SSRF 拦截）"
                aria-label="自定义 HTTPS Webhook 地址"
                className="font-mono-tabular text-hud-xs h-8 w-full rounded px-2.5 outline-none"
                style={{
                  background: "var(--surface)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink)",
                }}
              />
            )}

            {webhookKind !== "off" && (
              <>
                {secrets.webhook_configured ? (
                  <div
                    className="text-hud-xs flex items-center justify-between gap-2 rounded px-2.5 py-1.5"
                    style={{
                      background: "var(--surface)",
                      border: "1px solid var(--hairline)",
                    }}
                  >
                    <span
                      className="font-mono-tabular truncate"
                      style={{ color: "var(--st-done)" }}
                    >
                      {webhookKind === "wxpusher"
                        ? "AppToken"
                        : webhookKind === "serverchan"
                          ? "SendKey"
                          : "Bearer 密钥"}{" "}
                      已入库: {secrets.webhook_masked_hint || "****"}
                    </span>
                    <button
                      type="button"
                      onClick={() => void handleClearSecret("webhook")}
                      className="text-hud-2xs shrink-0 cursor-pointer transition-opacity hover:opacity-80"
                      style={{ color: "var(--st-error)" }}
                    >
                      抹除
                    </button>
                  </div>
                ) : (
                  <div className="flex items-center gap-1.5">
                    <input
                      type="password"
                      value={webhookSecretDraft}
                      onChange={(e) => setWebhookSecretDraft(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") {
                          e.preventDefault();
                          void handleSaveSecret("webhook");
                        }
                      }}
                      placeholder={
                        webhookKind === "wxpusher"
                          ? "粘贴 WxPusher AppToken（存入系统凭据库）"
                          : webhookKind === "serverchan"
                            ? "粘贴 Server酱 SendKey（存入系统凭据库）"
                            : "可选 Bearer Token（存入系统凭据库）"
                      }
                      aria-label="推送通道密钥"
                      className="font-mono-tabular text-hud-xs h-8 min-w-0 flex-1 rounded px-2.5 outline-none"
                      style={{
                        background: "var(--surface)",
                        border: "1px solid var(--hairline)",
                        color: "var(--ink)",
                      }}
                    />
                    <button
                      type="button"
                      disabled={!webhookSecretDraft.trim()}
                      onClick={() => void handleSaveSecret("webhook")}
                      className="hud-btn text-hud-xs h-8 shrink-0 cursor-pointer rounded px-2.5 disabled:opacity-45"
                      style={{
                        background: "var(--accent-soft)",
                        border: "1px solid var(--accent-border)",
                        color: "var(--accent)",
                      }}
                    >
                      存入
                    </button>
                  </div>
                )}

                <div className="flex items-center justify-between gap-2">
                  <span
                    className="text-hud-2xs"
                    style={{ color: "var(--ink-3)" }}
                  >
                    {webhookKind === "wxpusher"
                      ? "微信扫 WxPusher 公众号即可免公网接收提醒"
                      : webhookKind === "serverchan"
                        ? "基于 Server酱 Turbo 推送至个人微信"
                        : "发送脱敏 JSON 事件（自动阻止内网 SSRF）"}
                  </span>
                  <button
                    type="button"
                    disabled={testingChannel !== null}
                    onClick={() => void handleTestPush("webhook")}
                    className="text-hud-xs h-7 shrink-0 cursor-pointer rounded px-2.5 transition-colors hover:bg-[var(--hover)] disabled:opacity-45"
                    style={{
                      background: "var(--surface)",
                      border: "1px solid var(--hairline)",
                      color: "var(--ink)",
                    }}
                  >
                    {testingChannel === "webhook" ? "发送中..." : "测试推送"}
                  </button>
                </div>

                {webhookTestRes && (
                  <p
                    className="font-mono-tabular text-hud-2xs break-all"
                    style={{
                      color: webhookTestRes.ok
                        ? "var(--st-done)"
                        : "var(--st-error)",
                    }}
                  >
                    {webhookTestRes.message}
                    {webhookTestRes.latency_ms > 0
                      ? ` (${webhookTestRes.latency_ms}ms)`
                      : ""}
                  </p>
                )}
              </>
            )}
          </div>

          {status?.last_push_summary && (
            <p
              className="font-mono-tabular text-hud-2xs truncate"
              style={{ color: "var(--ink-3)" }}
            >
              最近推送：{status.last_push_summary}
            </p>
          )}
        </div>
      )}
    </section>
  );
}
