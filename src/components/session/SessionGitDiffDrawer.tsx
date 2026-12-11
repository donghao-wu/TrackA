import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { GitDiffSnapshot } from "../../types";
import { ChevronDownIcon, RefreshIcon } from "../Icons";
import { HudTooltip } from "../HudTooltip";

export function SessionGitDiffDrawer({
  sessionId,
  workspacePath,
  lastHeartbeatAtMs,
  modifiedFiles,
  isOpen,
  onFeedback,
}: {
  sessionId: string;
  workspacePath: string | null | undefined;
  lastHeartbeatAtMs: number;
  modifiedFiles: string[];
  isOpen: boolean;
  onFeedback: (msg: string, durationMs?: number) => void;
}) {
  const [gitDiff, setGitDiff] = useState<GitDiffSnapshot | null>(null);
  const [diffLoading, setDiffLoading] = useState(false);
  const [showAllGitFiles, setShowAllGitFiles] = useState(false);
  const [activeDiffFile, setActiveDiffFile] = useState<string | null>(null);
  const [diffPreviewText, setDiffPreviewText] = useState<string | null>(null);
  const [diffPreviewLoading, setDiffPreviewLoading] = useState(false);
  const diffReqSeqRef = useRef(0);
  const previewReqSeqRef = useRef(0);

  const loadGitDiff = async (forceRefresh: boolean) => {
    if (!workspacePath) return;
    const seq = ++diffReqSeqRef.current;
    setDiffLoading(true);
    try {
      const snap = await invoke<GitDiffSnapshot>("cmd_get_workspace_git_diff", {
        sessionId,
        forceRefresh,
      });
      if (seq === diffReqSeqRef.current) {
        setGitDiff(snap);
      }
    } catch {
      // Non-git or inaccessible workspace fails silently with zero UI noise
    } finally {
      if (seq === diffReqSeqRef.current) {
        setDiffLoading(false);
      }
    }
  };

  useEffect(() => {
    setGitDiff(null);
    setShowAllGitFiles(false);
    setActiveDiffFile(null);
    setDiffPreviewText(null);
    setDiffPreviewLoading(false);
  }, [sessionId, workspacePath]);

  useEffect(() => {
    if (!isOpen || !workspacePath) return;
    void loadGitDiff(false);
  }, [isOpen, sessionId, workspacePath, lastHeartbeatAtMs]);

  useEffect(() => {
    if (!isOpen) {
      setActiveDiffFile(null);
      setDiffPreviewText(null);
      setDiffPreviewLoading(false);
    }
  }, [isOpen]);

  const handleOpenFileInIde = async (relPath: string) => {
    try {
      const opened = await invoke<boolean>("cmd_open_workspace_file", {
        sessionId,
        relPath,
      });
      if (!opened) {
        onFeedback(`未能调起 IDE 打开 ${relPath}`, 2600);
      }
    } catch (err) {
      onFeedback(`打开文件失败: ${String(err)}`, 2600);
    }
  };

  const handleToggleFilePreview = async (relPath: string) => {
    if (activeDiffFile === relPath) {
      setActiveDiffFile(null);
      setDiffPreviewText(null);
      setDiffPreviewLoading(false);
      return;
    }
    const seq = ++previewReqSeqRef.current;
    setActiveDiffFile(relPath);
    setDiffPreviewText(null);
    setDiffPreviewLoading(true);
    try {
      const text = await invoke<string>("cmd_get_file_diff_preview", {
        sessionId,
        relPath,
      });
      if (seq === previewReqSeqRef.current) {
        setDiffPreviewText(text);
      }
    } catch (err) {
      if (seq === previewReqSeqRef.current) {
        setDiffPreviewText(`无法获取 Diff 预览: ${String(err)}`);
      }
    } finally {
      if (seq === previewReqSeqRef.current) {
        setDiffPreviewLoading(false);
      }
    }
  };

  const liveFiles = gitDiff?.is_git_repo ? gitDiff.files : [];
  const livePathSet = new Set(
    liveFiles.map((f) => f.rel_path.replace(/\\/g, "/").toLowerCase()),
  );
  const liveBaseSet = new Set(
    liveFiles.map((f) => {
      const norm = f.rel_path.replace(/\\/g, "/");
      const parts = norm.split("/");
      return parts[parts.length - 1].toLowerCase();
    }),
  );
  const fallbackModified = modifiedFiles.slice(-6).filter((f) => {
    const norm = f.replace(/\\/g, "/").replace(/^\.\//, "").toLowerCase();
    const parts = norm.split("/");
    const base = parts[parts.length - 1];
    return !livePathSet.has(norm) && !liveBaseSet.has(base);
  });

  if (liveFiles.length === 0 && fallbackModified.length === 0) {
    return null;
  }

  const visibleGitFiles = showAllGitFiles ? liveFiles : liveFiles.slice(0, 8);

  return (
    <div className="space-y-1.5">
      {liveFiles.length > 0 && gitDiff && (
        <div className="font-mono-tabular text-hud-xs flex items-center justify-between gap-2">
          <div className="flex items-center gap-1.5">
            <span style={{ color: "var(--ink-3)" }}>工作区变更</span>
            <span style={{ color: "var(--ink-2)" }}>
              {liveFiles.length}
              {gitDiff.truncated ? "+" : ""} files
            </span>
            <span style={{ color: "var(--st-done)" }}>
              +{gitDiff.total_insertions}
            </span>
            <span style={{ color: "var(--st-error)" }}>
              -{gitDiff.total_deletions}
            </span>
          </div>
          <HudTooltip content="刷新实时 Git Diff 统计" placement="top">
            <button
              type="button"
              onClick={() => void loadGitDiff(true)}
              disabled={diffLoading}
              aria-label="刷新实时 Git Diff 统计"
              className="inline-flex h-5.5 w-5.5 cursor-pointer items-center justify-center rounded transition-colors hover:bg-[var(--hover)] disabled:opacity-50"
              style={{ color: "var(--ink-3)" }}
            >
              <span className={diffLoading ? "animate-spin" : ""}>
                <RefreshIcon size={11} />
              </span>
            </button>
          </HudTooltip>
        </div>
      )}

      <div className="flex flex-wrap items-center gap-1.5">
        {visibleGitFiles.map((f) => {
          const isPreviewing = activeDiffFile === f.rel_path;
          const segs = f.rel_path.split("/");
          const shortLabel =
            segs.length > 1
              ? `${segs[segs.length - 2]}/${segs[segs.length - 1]}`
              : f.rel_path;
          return (
            <div
              key={f.rel_path}
              className="font-mono-tabular text-hud-xs inline-flex max-w-full items-center overflow-hidden rounded"
              style={{
                background: "var(--shell-solid)",
                border: `1px solid ${
                  isPreviewing ? "var(--accent-border)" : "var(--hairline)"
                }`,
              }}
            >
              <HudTooltip content={`在 IDE 中打开: ${f.rel_path}`} placement="top">
                <button
                  type="button"
                  onClick={() => void handleOpenFileInIde(f.rel_path)}
                  className="max-w-[180px] cursor-pointer truncate px-2 py-0.5 text-left transition-colors hover:bg-[var(--hover)]"
                  style={{ color: "var(--ink-2)" }}
                >
                  {shortLabel}
                </button>
              </HudTooltip>
              <HudTooltip
                content={
                  isPreviewing
                    ? "收起 Diff 预览"
                    : `内联预览前 40 行脱敏 Diff: ${f.rel_path}`
                }
                placement="top"
              >
                <button
                  type="button"
                  onClick={() => void handleToggleFilePreview(f.rel_path)}
                  className="inline-flex shrink-0 cursor-pointer items-center gap-1 px-1.5 py-0.5 transition-colors hover:bg-[var(--hover)]"
                  style={{
                    borderLeft: "1px solid var(--hairline)",
                    background: isPreviewing
                      ? "var(--accent-soft)"
                      : "transparent",
                  }}
                >
                  {f.is_binary ? (
                    <span style={{ color: "var(--ink-3)" }}>bin</span>
                  ) : f.is_untracked ? (
                    <span style={{ color: "var(--st-done)" }}>
                      {f.insertions > 0 ? `+${f.insertions}` : "新"}
                    </span>
                  ) : (
                    <>
                      {f.insertions > 0 && (
                        <span style={{ color: "var(--st-done)" }}>
                          +{f.insertions}
                        </span>
                      )}
                      {f.deletions > 0 && (
                        <span style={{ color: "var(--st-error)" }}>
                          -{f.deletions}
                        </span>
                      )}
                      {f.insertions === 0 && f.deletions === 0 && (
                        <span style={{ color: "var(--ink-3)" }}>0</span>
                      )}
                    </>
                  )}
                  <span
                    className="inline-flex transition-transform duration-150"
                    style={{
                      color: isPreviewing ? "var(--accent)" : "var(--ink-3)",
                      transform: isPreviewing
                        ? "rotate(180deg)"
                        : "rotate(0deg)",
                    }}
                  >
                    <ChevronDownIcon size={10} />
                  </span>
                </button>
              </HudTooltip>
            </div>
          );
        })}

        {liveFiles.length > 8 && (
          <button
            type="button"
            onClick={() => setShowAllGitFiles((v) => !v)}
            className="font-mono-tabular text-hud-xs cursor-pointer rounded px-2 py-0.5 transition-colors hover:bg-[var(--hover)]"
            style={{
              color: "var(--ink-3)",
              border: "1px solid var(--hairline)",
            }}
          >
            {showAllGitFiles ? "收起" : `+${liveFiles.length - 8}`}
          </button>
        )}

        {fallbackModified.map((f) => {
          const canOpen = Boolean(workspacePath);
          return canOpen ? (
            <HudTooltip key={f} content={`在 IDE 中打开: ${f}`} placement="top">
              <button
                type="button"
                onClick={() => void handleOpenFileInIde(f)}
                className="font-mono-tabular text-hud-xs max-w-[190px] cursor-pointer truncate rounded px-2 py-0.5 transition-colors hover:bg-[var(--hover)]"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink-3)",
                }}
              >
                {f}
              </button>
            </HudTooltip>
          ) : (
            <HudTooltip key={f} content={f} placement="top">
              <span
                className="font-mono-tabular text-hud-xs max-w-[190px] truncate rounded px-2 py-0.5"
                style={{
                  background: "var(--shell-solid)",
                  border: "1px solid var(--hairline)",
                  color: "var(--ink-3)",
                }}
              >
                {f}
              </span>
            </HudTooltip>
          );
        })}
      </div>

      {/* Inline Scrubbed 40-Line Unified Diff Viewer */}
      {activeDiffFile && (
        <div
          className="overflow-hidden rounded-md"
          style={{
            background: "var(--shell-solid)",
            border: "1px solid var(--hairline)",
          }}
        >
          <div
            className="font-mono-tabular text-hud-2xs flex items-center justify-between gap-2 px-2.5 py-1.5"
            style={{
              background: "var(--well)",
              borderBottom: "1px solid var(--hairline)",
            }}
          >
            <HudTooltip
              content={activeDiffFile}
              placement="top"
              className="min-w-0"
            >
              <span className="truncate" style={{ color: "var(--ink-2)" }}>
                {activeDiffFile}
              </span>
            </HudTooltip>
            <div className="flex shrink-0 items-center gap-2.5">
              <button
                type="button"
                onClick={() => void handleOpenFileInIde(activeDiffFile)}
                className="cursor-pointer transition-opacity hover:opacity-80"
                style={{ color: "var(--accent)" }}
              >
                IDE 打开
              </button>
              <button
                type="button"
                onClick={() => {
                  setActiveDiffFile(null);
                  setDiffPreviewText(null);
                }}
                className="cursor-pointer transition-opacity hover:opacity-80"
                style={{ color: "var(--ink-3)" }}
              >
                收起
              </button>
            </div>
          </div>
          <div className="hud-scroller max-h-[220px] overflow-x-auto p-2">
            {diffPreviewLoading ? (
              <p
                className="font-mono-tabular text-hud-xs px-1 py-2"
                style={{ color: "var(--ink-3)" }}
              >
                正在读取脱敏 Diff 预览...
              </p>
            ) : (
              <pre className="font-mono-tabular text-hud-xs m-0 leading-[1.5] whitespace-pre">
                {(diffPreviewText ?? "").split("\n").map((line, idx) => {
                  const isAdd =
                    line.startsWith("+") && !line.startsWith("+++");
                  const isDel =
                    line.startsWith("-") && !line.startsWith("---");
                  const isHunk = line.startsWith("@@");
                  const isMeta =
                    line.startsWith("diff ") ||
                    line.startsWith("index ") ||
                    line.startsWith("--- ") ||
                    line.startsWith("+++ ");
                  return (
                    <div
                      key={idx}
                      className="px-1"
                      style={{
                        color: isAdd
                          ? "var(--st-done)"
                          : isDel
                            ? "var(--st-error)"
                            : isHunk
                              ? "var(--accent)"
                              : isMeta
                                ? "var(--ink-3)"
                                : "var(--ink-2)",
                        background: isAdd
                          ? "var(--st-done-soft)"
                          : isDel
                            ? "var(--st-error-soft)"
                            : "transparent",
                      }}
                    >
                      {line || " "}
                    </div>
                  );
                })}
              </pre>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
