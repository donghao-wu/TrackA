import type { CommandRiskLevel, SessionRecord } from "../../types";

export interface StatusMeta {
  label: string;
  ledClass: string;
  textColor: string;
  railColor: string | null;
}

export function getStatusMeta(s: SessionRecord): StatusMeta {
  if (s.status === "WAITING_APPROVAL") {
    if (s.approval_confidence === "confirmed") {
      const isHigh = s.risk_level === "high";
      return {
        label: "待审批",
        ledClass: isHigh ? "led-error" : "led-wait",
        textColor: isHigh ? "var(--st-error)" : "var(--st-wait)",
        railColor: isHigh ? "var(--st-error)" : "var(--st-wait)",
      };
    }
    return {
      label: "疑似等待",
      ledClass: "led-wait",
      textColor: "var(--st-wait)",
      railColor: null,
    };
  }
  switch (s.status) {
    case "WAITING_INPUT":
      return {
        label: "待回复",
        ledClass: "led-wait",
        textColor: "var(--st-wait)",
        railColor: "var(--st-wait)",
      };
    case "ERROR":
      return {
        label: "异常",
        ledClass: "led-error",
        textColor: "var(--st-error)",
        railColor: "var(--st-error)",
      };
    case "RUNNING":
      return {
        label: "进行中",
        ledClass: "led-running",
        textColor: "var(--st-running)",
        railColor: null,
      };
    case "STALLED":
      return {
        label: "疑似卡死",
        ledClass: "led-wait",
        textColor: "var(--st-wait)",
        railColor: "var(--st-wait)",
      };
    case "COMPLETED":
      return {
        label: s.flags.unread ? "已完成" : "已阅",
        ledClass: "led-done",
        textColor: "var(--st-done)",
        railColor: null,
      };
    default:
      return {
        label: "待命",
        ledClass: "led-idle",
        textColor: "var(--ink-3)",
        railColor: null,
      };
  }
}

export function getRiskBadgeMeta(level: CommandRiskLevel | null | undefined): {
  label: string;
  bg: string;
  border: string;
  color: string;
  title: string;
} | null {
  switch (level) {
    case "high":
      return {
        label: "高危",
        bg: "var(--st-error-soft)",
        border: "var(--st-error-border)",
        color: "var(--st-error)",
        title:
          "检测到破坏性删除、强制覆盖或敏感路径高危操作，请仔细核对命令后再放行",
      };
    case "medium":
      return {
        label: "变更",
        bg: "var(--st-wait-soft)",
        border: "var(--st-wait-border)",
        color: "var(--st-wait)",
        title: "包含文件修改、依赖安装或常规状态变更",
      };
    case "low":
      return {
        label: "只读",
        bg: "var(--well)",
        border: "var(--hairline)",
        color: "var(--ink-3)",
        title: "纯查询或本地测试验证命令",
      };
    default:
      return null;
  }
}
