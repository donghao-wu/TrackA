import { useId } from "react";
import type {
  AppSettings,
  PillAvatarId,
  SessionRecord,
  SessionSummaryCounts,
} from "../types";

export type AvatarMood =
  | "idle"
  | "running"
  | "waiting"
  | "error"
  | "completed"
  | "dnd";

export function deriveAvatarMood(
  counts: SessionSummaryCounts,
  settings: Pick<AppSettings, "dnd">,
  sessions?: SessionRecord[],
): AvatarMood {
  if (settings.dnd) return "dnd";
  const hasHighRisk =
    sessions?.some(
      (s) =>
        !s.parent_session_id &&
        s.status === "WAITING_APPROVAL" &&
        s.approval_confidence === "confirmed" &&
        s.risk_level === "high",
    ) ?? false;
  if (counts.error > 0 || hasHighRisk) return "error";
  if (counts.waiting_action > 0) return "waiting";
  if (counts.running > 0) return "running";
  if (counts.completed_unread > 0) return "completed";
  return "idle";
}

export function avatarMoodColor(mood: AvatarMood): string {
  switch (mood) {
    case "running":
      return "var(--st-running)";
    case "waiting":
      return "var(--st-wait)";
    case "error":
      return "var(--st-error)";
    case "completed":
      return "var(--st-done)";
    case "dnd":
    case "idle":
    default:
      return "var(--ink-3)";
  }
}

export function avatarMoodGlow(mood: AvatarMood): string {
  switch (mood) {
    case "running":
      return "rgba(56, 189, 248, 0.36)";
    case "waiting":
      return "rgba(229, 169, 60, 0.42)";
    case "error":
      return "rgba(224, 90, 109, 0.48)";
    case "completed":
      return "rgba(61, 166, 120, 0.38)";
    default:
      return "rgba(148, 163, 184, 0.18)";
  }
}

interface IslandAvatarProps {
  avatar: PillAvatarId;
  mood: AvatarMood;
  size?: number;
  customAvatarUrl?: string | null;
  className?: string;
}

/**
 * Pure vector + CSS animated capsule personas (strict 0 Emoji) plus CSP-safe
 * custom raster avatar wrapper with semantic status ring.
 */
export function IslandAvatar({
  avatar,
  mood,
  size = 18,
  customAvatarUrl = null,
  className = "",
}: IslandAvatarProps) {
  const uid = useId().replace(/:/g, "");
  const tone = avatarMoodColor(mood);

  if (avatar === "custom_image" && customAvatarUrl) {
    return (
      <span
        className={`relative inline-flex shrink-0 items-center justify-center rounded-full ${className}`}
        style={{
          width: size,
          height: size,
          boxShadow: `0 0 0 1.5px ${tone}`,
          background: "var(--well)",
        }}
        aria-hidden="true"
      >
        <img
          src={customAvatarUrl}
          alt=""
          className="h-full w-full rounded-full object-cover"
          draggable={false}
        />
        {(mood === "waiting" || mood === "error") && (
          <span
            className="absolute -right-0.5 -top-0.5 h-2 w-2 rounded-full"
            style={{
              background: tone,
              boxShadow: "0 0 0 1.5px var(--shell-solid)",
            }}
          />
        )}
      </span>
    );
  }

  if (avatar === "companion_eye") {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={`shrink-0 ${className}`}
      >
        <rect
          x="2.2"
          y="5.2"
          width="19.6"
          height="13.6"
          rx="6.8"
          fill="var(--well)"
          stroke={tone}
          strokeWidth="1.7"
        />
        {mood === "error" ? (
          <g stroke={tone} strokeWidth="1.9" strokeLinecap="round">
            <path d="M7.2 9.6 10.4 14.4" />
            <path d="M10.4 9.6 7.2 14.4" />
            <path d="M13.6 9.6 16.8 14.4" />
            <path d="M16.8 9.6 13.6 14.4" />
          </g>
        ) : mood === "completed" ? (
          <g
            stroke={tone}
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
            className="avatar-eye-blink"
          >
            <path d="M6.8 12.6 Q8.8 9.8 10.8 12.6" />
            <path d="M13.2 12.6 Q15.2 9.8 17.2 12.6" />
          </g>
        ) : mood === "waiting" ? (
          <g className="avatar-eye-blink">
            <circle cx="8.8" cy="12" r="2.2" fill={tone} />
            <circle cx="15.2" cy="12" r="2.2" fill={tone} />
            <circle cx="9.4" cy="11.3" r="0.65" fill="var(--shell-solid)" />
            <circle cx="15.8" cy="11.3" r="0.65" fill="var(--shell-solid)" />
          </g>
        ) : mood === "running" ? (
          <g className="avatar-eye-scan">
            <rect x="7.1" y="9.8" width="3.2" height="4.4" rx="1.6" fill={tone} />
            <rect x="13.7" y="9.8" width="3.2" height="4.4" rx="1.6" fill={tone} />
          </g>
        ) : (
          <g className="avatar-eye-blink" opacity={mood === "dnd" ? 0.55 : 0.85}>
            <line
              x1="6.8"
              y1="12"
              x2="10.4"
              y2="12"
              stroke={tone}
              strokeWidth="2"
              strokeLinecap="round"
            />
            <line
              x1="13.6"
              y1="12"
              x2="17.2"
              y2="12"
              stroke={tone}
              strokeWidth="2"
              strokeLinecap="round"
            />
          </g>
        )}
      </svg>
    );
  }

  if (avatar === "companion_cat") {
    const perkClass =
      mood === "running" || mood === "waiting" ? "avatar-cat-perk" : "";
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        aria-hidden="true"
        className={`shrink-0 ${className}`}
      >
        <g className={perkClass}>
          {/* Geometric cat ears + head silhouette */}
          <path
            d="M4.5 11.2V5.3L8.8 8.3H15.2L19.5 5.3V11.2C19.5 16.2 16.4 19.5 12 19.5C7.6 19.5 4.5 16.2 4.5 11.2Z"
            fill="var(--well)"
            stroke={tone}
            strokeWidth="1.65"
            strokeLinejoin="round"
          />
        </g>
        {mood === "error" ? (
          <g stroke={tone} strokeWidth="1.7" strokeLinecap="round">
            <path d="M8.1 11.8 10.3 14" />
            <path d="M10.3 11.8 8.1 14" />
            <path d="M13.7 11.8 15.9 14" />
            <path d="M15.9 11.8 13.7 14" />
          </g>
        ) : mood === "completed" ? (
          <g
            stroke={tone}
            strokeWidth="1.75"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <path d="M7.8 13.2 Q9.2 11.4 10.6 13.2" />
            <path d="M13.4 13.2 Q14.8 11.4 16.2 13.2" />
          </g>
        ) : mood === "waiting" ? (
          <g>
            <circle cx="9.2" cy="12.8" r="1.55" fill={tone} />
            <circle cx="14.8" cy="12.8" r="1.55" fill={tone} />
            <polygon points="12,3.4 13.5,5.3 12,7.2 10.5,5.3" fill={tone} />
          </g>
        ) : mood === "running" ? (
          <g className="avatar-eye-scan">
            <circle cx="9.2" cy="12.9" r="1.4" fill={tone} />
            <circle cx="14.8" cy="12.9" r="1.4" fill={tone} />
          </g>
        ) : (
          <g stroke={tone} strokeWidth="1.7" strokeLinecap="round" opacity="0.8">
            <line x1="8" y1="13" x2="10.4" y2="13" />
            <line x1="13.6" y1="13" x2="16" y2="13" />
          </g>
        )}
        {/* Minimal nose */}
        <circle cx="12" cy="15.4" r="0.85" fill={tone} opacity="0.8" />
      </svg>
    );
  }

  // Default: `radar` (also graceful fallback if custom_image has no file uploaded yet)
  const isCustomPlaceholder = avatar === "custom_image" && !customAvatarUrl;
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
      className={`shrink-0 ${className}`}
    >
      <defs>
        <linearGradient id={`rad-${uid}`} x1="12" y1="3" x2="21" y2="12" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor={tone} stopOpacity="0.95" />
          <stop offset="100%" stopColor={tone} stopOpacity="0.05" />
        </linearGradient>
      </defs>
      <circle
        cx="12"
        cy="12"
        r="9"
        stroke={tone}
        strokeWidth="1.65"
        strokeDasharray={isCustomPlaceholder ? "3.5 3" : "42 14"}
        strokeLinecap="round"
        opacity={mood === "idle" || mood === "dnd" ? 0.6 : 0.92}
      />
      <circle
        cx="12"
        cy="12"
        r="5.1"
        stroke={tone}
        strokeWidth="1.2"
        opacity={mood === "waiting" || mood === "error" ? 0.72 : 0.36}
      />
      {mood === "running" && (
        <g className="avatar-radar-sweep">
          <path
            d="M12 12 L12 3.2 A8.8 8.8 0 0 1 20.4 9.4 Z"
            fill={`url(#rad-${uid})`}
          />
          <line
            x1="12"
            y1="12"
            x2="12"
            y2="3.4"
            stroke={tone}
            strokeWidth="1.6"
            strokeLinecap="round"
          />
        </g>
      )}
      {mood === "completed" ? (
        <path
          d="M9.1 12.2 L11.1 14.2 L15.2 10.1"
          stroke={tone}
          strokeWidth="2"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      ) : mood === "error" ? (
        <g stroke={tone} strokeWidth="2" strokeLinecap="round">
          <line x1="12" y1="8.2" x2="12" y2="12.8" />
          <circle cx="12" cy="15.6" r="1.1" fill={tone} stroke="none" />
        </g>
      ) : (
        <circle cx="12" cy="12" r={mood === "waiting" ? 3.1 : 2.5} fill={tone} />
      )}
    </svg>
  );
}
