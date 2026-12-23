import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { UpdateCheckResult } from "../../types";
import { HudTooltip } from "../HudTooltip";
import type { SettingsNotice } from "./SettingsPrimitives";

const OFFICIAL_RELEASES_URL = "https://github.com/donghao-wu/TrackA/releases";

function formatIsoDate(raw?: string | null): string | null {
  if (!raw) return null;
  const trimmed = raw.trim();
  const match = /^(\d{4}-\d{2}-\d{2})/.exec(trimmed);
  return match ? match[1] : null;
}

export function VersionAndUpdateSection({
  mac,
  setNotice,
}: {
  mac: boolean;
  setNotice: (notice: SettingsNotice | null) => void;
}) {
  const [appVersion, setAppVersion] = useState<string>("");
  const [checking, setChecking] = useState(false);
  const [result, setResult] = useState<UpdateCheckResult | null>(null);

  useEffect(() => {
    void invoke<string>("cmd_get_app_version")
      .then((ver) => {
        if (ver) setAppVersion(ver.trim());
      })
      .catch(() => {});
  }, []);

  const handleCheckUpdates = async () => {
    if (checking) return;
    setChecking(true);
    setNotice(null);
    try {
      const res = await invoke<UpdateCheckResult>("cmd_check_for_updates");
      setResult(res);
    } catch (err) {
      setResult({
        current_version: appVersion || "0.0.0",
        latest_version: null,
        has_update: false,
        release_url: OFFICIAL_RELEASES_URL,
        asset_name: null,
        asset_url: null,
        published_at: null,
        notes_preview: null,
        error: `检查更新失败: ${String(err)}`,
      });
    } finally {
      setChecking(false);
    }
  };

  const handleOpenReleaseUrl = async (url?: string | null) => {
    const target = url?.trim() || OFFICIAL_RELEASES_URL;
    try {
      await invoke<boolean>("cmd_open_release_url", { url: target });
    } catch (err) {
      setNotice({ text: `打开官方发布页失败: ${String(err)}`, isError: true });
    }
  };

  const publishedDate = formatIsoDate(result?.published_at);

  return (
    <section
      className="space-y-2.5 px-4 py-3.5"
      style={{ borderBottom: "1px solid var(--hairline)" }}
    >
      <div className="flex items-center justify-between gap-2">
        <h2
          className="text-hud-xs font-medium tracking-wide"
          style={{ color: "var(--ink-3)" }}
        >
          版本与更新
        </h2>
        <HudTooltip
          content="遵循 Local-First 隐私原则：启动时零后台外网请求，仅在点击按钮时查询官方 GitHub Releases"
          placement="top"
        >
          <span
            className="font-mono-tabular text-hud-2xs"
            style={{ color: "var(--ink-3)" }}
          >
            手动检查 · 默认零外网
          </span>
        </HudTooltip>
      </div>

      <div className="flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-center gap-2">
          <span
            className="font-mono-tabular text-hud-sm font-semibold"
            style={{ color: "var(--ink)" }}
          >
            TrackA {appVersion ? `v${appVersion}` : ""}
          </span>
          <span
            className="font-mono-tabular text-hud-2xs rounded px-1.5 py-0.5"
            style={{
              background: "var(--well)",
              border: "1px solid var(--hairline)",
              color: "var(--ink-2)",
            }}
          >
            {mac ? "macOS" : "Windows"}
          </span>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          <HudTooltip content="在浏览器打开官方 GitHub Releases 列表" placement="top">
            <button
              type="button"
              onClick={() => void handleOpenReleaseUrl(OFFICIAL_RELEASES_URL)}
              className="hud-btn text-hud-xs h-7 cursor-pointer rounded px-2.5"
              style={{
                background: "var(--well)",
                border: "1px solid var(--hairline)",
                color: "var(--ink-2)",
              }}
            >
              Releases
            </button>
          </HudTooltip>
          <button
            type="button"
            disabled={checking}
            onClick={() => void handleCheckUpdates()}
            className="hud-btn text-hud-xs h-7 cursor-pointer rounded px-2.5 font-medium disabled:opacity-45"
            style={{
              background: "var(--accent-soft)",
              border: "1px solid var(--accent-border)",
              color: "var(--accent)",
            }}
          >
            {checking ? "检查中..." : "检查更新"}
          </button>
        </div>
      </div>

      {result && (
        <div
          className="space-y-2 rounded-md px-3 py-2.5"
          style={{
            background: "var(--well)",
            border: `1px solid ${
              result.error
                ? "var(--st-error-border)"
                : result.has_update
                  ? "var(--accent-border)"
                  : "var(--hairline)"
            }`,
          }}
        >
          {result.error ? (
            <div className="flex items-center justify-between gap-2">
              <p
                className="text-hud-xs leading-snug"
                style={{ color: "var(--st-error)" }}
              >
                {result.error}
              </p>
              <button
                type="button"
                onClick={() => void handleOpenReleaseUrl(result.release_url)}
                className="text-hud-2xs shrink-0 cursor-pointer transition-opacity hover:opacity-80"
                style={{ color: "var(--accent)" }}
              >
                打开网页
              </button>
            </div>
          ) : result.has_update ? (
            <>
              <div className="flex items-center justify-between gap-2">
                <div className="flex min-w-0 items-center gap-2">
                  <span className="led-dot led-done" />
                  <span
                    className="font-mono-tabular text-hud-xs font-semibold"
                    style={{ color: "var(--ink)" }}
                  >
                    发现新版本 v{result.latest_version}
                  </span>
                </div>
                {publishedDate && (
                  <span
                    className="font-mono-tabular text-hud-2xs shrink-0"
                    style={{ color: "var(--ink-3)" }}
                  >
                    {publishedDate}
                  </span>
                )}
              </div>

              {result.notes_preview && (
                <p
                  className="text-hud-2xs leading-relaxed"
                  style={{ color: "var(--ink-2)" }}
                >
                  {result.notes_preview}
                </p>
              )}

              <div className="flex flex-wrap items-center gap-1.5 pt-0.5">
                {result.asset_url && (
                  <HudTooltip
                    content={result.asset_name || "下载当前平台安装包"}
                    placement="top"
                  >
                    <button
                      type="button"
                      onClick={() => void handleOpenReleaseUrl(result.asset_url)}
                      className="hud-btn text-hud-xs h-7 cursor-pointer rounded px-2.5 font-medium"
                      style={{
                        background: "var(--accent-soft)",
                        border: "1px solid var(--accent-border)",
                        color: "var(--accent)",
                      }}
                    >
                      下载安装包
                    </button>
                  </HudTooltip>
                )}
                <button
                  type="button"
                  onClick={() => void handleOpenReleaseUrl(result.release_url)}
                  className="hud-btn text-hud-xs h-7 cursor-pointer rounded px-2.5"
                  style={{
                    background: "var(--shell-solid)",
                    border: "1px solid var(--hairline)",
                    color: "var(--ink-2)",
                  }}
                >
                  查看更新日志
                </button>
              </div>
            </>
          ) : (
            <div className="flex items-center justify-between gap-2">
              <div className="flex min-w-0 items-center gap-2">
                <span className="led-dot led-done" />
                <span
                  className="font-mono-tabular text-hud-xs"
                  style={{ color: "var(--st-done)" }}
                >
                  已是最新版本 (v{result.latest_version || appVersion})
                </span>
              </div>
              <button
                type="button"
                onClick={() => void handleOpenReleaseUrl(result.release_url)}
                className="text-hud-2xs shrink-0 cursor-pointer transition-opacity hover:opacity-80"
                style={{ color: "var(--ink-2)" }}
              >
                更新日志
              </button>
            </div>
          )}
        </div>
      )}
    </section>
  );
}
