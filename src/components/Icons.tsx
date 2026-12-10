import { useId } from "react";
import { agentKey, formatAgentLabel } from "../types";

export function TrackaRadarIcon({ size = 16 }: { size?: number }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      aria-hidden="true"
      className="shrink-0"
    >
      <circle
        cx="12"
        cy="12"
        r="9"
        stroke="var(--accent)"
        strokeWidth="1.75"
        strokeDasharray="43 13.5"
        strokeLinecap="round"
      />
      <circle
        cx="12"
        cy="12"
        r="5"
        stroke="var(--accent)"
        strokeWidth="1.35"
        opacity="0.52"
      />
      <circle cx="12" cy="12" r="2.3" fill="var(--accent)" />
    </svg>
  );
}

/**
 * Official recognizable brand vector logos for every supported AI coding agent.
 * Strict zero-emoji policy; uses per-instance `useId()` for SVG gradient IDs.
 */
export function AgentLogo({
  agent,
  size = 15,
}: {
  agent: string | { custom: string };
  size?: number;
}) {
  const uid = useId().replace(/:/g, "");
  const key = agentKey(agent).toLowerCase();
  const label = formatAgentLabel(agent);

  switch (key) {
    case "claude_code":
    case "claude":
      return (
        <svg
          width={size}
          height={size}
          viewBox="0 0 24 24"
          fill="none"
          aria-label={label}
          className="shrink-0"
        >
          <g fill="#D97757">
            <rect x="11.05" y="2" width="1.9" height="7.6" rx="0.95" />
            <rect x="11.05" y="14.4" width="1.9" height="7.6" rx="0.95" />
            <rect x="11.05" y="2" width="1.9" height="7.6" rx="0.95" transform="rotate(30 12 12)" />
            <rect x="11.05" y="14.4" width="1.9" height="7.6" rx="0.95" transform="rotate(30 12 12)" />
            <rect x="11.05" y="2" width="1.9" height="7.6" rx="0.95" transform="rotate(60 12 12)" />
            <rect x="11.05" y="14.4" width="1.9" height="7.6" rx="0.95" transform="rotate(60 12 12)" />
            <rect x="11.05" y="2" width="1.9" height="7.6" rx="0.95" transform="rotate(90 12 12)" />
            <rect x="11.05" y="14.4" width="1.9" height="7.6" rx="0.95" transform="rotate(90 12 12)" />
            <rect x="11.05" y="2" width="1.9" height="7.6" rx="0.95" transform="rotate(120 12 12)" />
            <rect x="11.05" y="14.4" width="1.9" height="7.6" rx="0.95" transform="rotate(120 12 12)" />
            <rect x="11.05" y="2" width="1.9" height="7.6" rx="0.95" transform="rotate(150 12 12)" />
            <rect x="11.05" y="14.4" width="1.9" height="7.6" rx="0.95" transform="rotate(150 12 12)" />
            <circle cx="12" cy="12" r="2.3" />
          </g>
        </svg>
      );

    case "antigravity":
      return (
        <svg
          width={size}
          height={size}
          viewBox="0 0 24 24"
          fill="none"
          aria-label={label}
          className="shrink-0"
        >
          <defs>
            <linearGradient
              id={`ag-${uid}`}
              x1="4"
              y1="20"
              x2="20"
              y2="4"
              gradientUnits="userSpaceOnUse"
            >
              <stop offset="0%" stopColor="#34A853" />
              <stop offset="48%" stopColor="#4285F4" />
              <stop offset="100%" stopColor="#38BDF8" />
            </linearGradient>
          </defs>
          <path
            d="M4.2 19.6C6.4 13.4 9.1 5.2 12 4.2C14.9 5.2 17.6 13.4 19.8 19.6C20.2 20.6 19.1 21.1 18.2 20.2C16.2 18.1 14.3 15.6 12 15.6C9.7 15.6 7.8 18.1 5.8 20.2C4.9 21.1 3.8 20.6 4.2 19.6Z"
            fill={`url(#ag-${uid})`}
          />
        </svg>
      );

    case "cursor":
      return (
        <svg
          width={size}
          height={size}
          viewBox="0 0 24 24"
          fill="none"
          aria-label={label}
          className="shrink-0"
        >
          <polygon
            points="12,2 21,7.2 21,16.8 12,22 3,16.8 3,7.2"
            fill="var(--logo-mono-dim)"
          />
          <polygon
            points="12,2 21,7.2 12,12.4 3,7.2"
            fill="var(--logo-mono-mid)"
          />
          <polygon
            points="12,2 21,7.2 12,22 12,12.4 3,7.2"
            fill="var(--logo-mono)"
            opacity="0.92"
          />
        </svg>
      );

    case "codex_cli":
    case "codex":
      return (
        <svg
          width={size}
          height={size}
          viewBox="0 0 24 24"
          fill="none"
          aria-label={label}
          className="shrink-0"
        >
          <path
            d="M22.28 9.82a5.98 5.98 0 0 0-.52-4.91 6.05 6.05 0 0 0-6.51-2.9A6.07 6.07 0 0 0 4.98 4.18a5.98 5.98 0 0 0-4 2.9 6.05 6.05 0 0 0 .74 7.1 5.98 5.98 0 0 0 .51 4.91 6.05 6.05 0 0 0 6.51 2.9 5.98 5.98 0 0 0 4.51 2.01 6.06 6.06 0 0 0 5.77-4.21 5.99 5.99 0 0 0 4-2.9 6.06 6.06 0 0 0-.74-7.07zM13.26 22.43a4.48 4.48 0 0 1-2.88-1.04l.14-.08 4.78-2.76a.8.8 0 0 0 .39-.68v-6.74l2.02 1.17a.07.07 0 0 1 .04.05v5.58a4.5 4.5 0 0 1-4.49 4.5zM3.6 18.3a4.47 4.47 0 0 1-.54-3.01l.14.09 4.78 2.76a.77.77 0 0 0 .78 0l5.84-3.37v2.33a.08.08 0 0 1-.03.06l-4.84 2.79a4.5 4.5 0 0 1-6.13-1.65zM2.34 7.9a4.49 4.49 0 0 1 2.37-1.97V11.6a.77.77 0 0 0 .39.68l5.81 3.35-2.02 1.17a.08.08 0 0 1-.07 0l-4.83-2.79A4.5 4.5 0 0 1 2.34 7.9zm16.6 3.86-5.84-3.37 2.02-1.16a.08.08 0 0 1 .07 0l4.83 2.79a4.49 4.49 0 0 1-.68 8.1v-5.68a.79.79 0 0 0-.4-.68zm2.01-3.02-.14-.09-4.77-2.78a.78.78 0 0 0-.79 0L9.41 9.23V6.9a.07.07 0 0 1 .03-.06l4.83-2.79a4.5 4.5 0 0 1 6.68 4.69zM8.31 12.86l-2.02-1.16a.08.08 0 0 1-.04-.06V6.07a4.5 4.5 0 0 1 7.38-3.45l-.14.08-4.78 2.76a.8.8 0 0 0-.39.68zm1.1-2.37 2.6-1.5 2.6 1.5v3l-2.6 1.5-2.6-1.5z"
            fill="var(--logo-mono)"
          />
        </svg>
      );

    case "gemini_cli":
    case "gemini":
      return (
        <svg
          width={size}
          height={size}
          viewBox="0 0 24 24"
          fill="none"
          aria-label={label}
          className="shrink-0"
        >
          <defs>
            <linearGradient
              id={`gm-${uid}`}
              x1="2"
              y1="2"
              x2="22"
              y2="22"
              gradientUnits="userSpaceOnUse"
            >
              <stop offset="0%" stopColor="#4285F4" />
              <stop offset="55%" stopColor="#38BDF8" />
              <stop offset="100%" stopColor="#8B7CE8" />
            </linearGradient>
          </defs>
          <path
            d="M12 2C12.7 7.4 16.6 11.3 22 12C16.6 12.7 12.7 16.6 12 22C11.3 16.6 7.4 12.7 2 12C7.4 11.3 11.3 7.4 12 2Z"
            fill={`url(#gm-${uid})`}
          />
        </svg>
      );

    case "windsurf":
      return (
        <svg
          width={size}
          height={size}
          viewBox="0 0 24 24"
          fill="none"
          aria-label={label}
          className="shrink-0"
        >
          <path
            d="M4 17.5C6.8 11 10.5 7 19.5 6C15.5 9.5 14 13 12.5 17.5H9.2C10.5 13.8 11.8 11.2 14.2 9.4C10.4 10.5 8.2 13.4 6.8 17.5H4Z"
            fill="#09B6A2"
          />
        </svg>
      );

    case "opencode":
      return (
        <svg
          width={size}
          height={size}
          viewBox="0 0 24 24"
          fill="none"
          aria-label={label}
          className="shrink-0"
        >
          <rect
            x="4"
            y="4"
            width="16"
            height="16"
            rx="3"
            stroke="var(--logo-mono)"
            strokeWidth="1.8"
          />
          <rect
            x="8.5"
            y="8.5"
            width="7"
            height="7"
            rx="1"
            fill="var(--logo-mono)"
          />
        </svg>
      );

    case "cline":
      return (
        <svg
          width={size}
          height={size}
          viewBox="0 0 24 24"
          fill="none"
          aria-label={label}
          className="shrink-0"
        >
          <rect
            x="3.5"
            y="6"
            width="17"
            height="12"
            rx="4"
            stroke="var(--logo-mono)"
            strokeWidth="1.7"
          />
          <circle cx="9.2" cy="12" r="1.6" fill="var(--logo-mono)" />
          <circle cx="14.8" cy="12" r="1.6" fill="var(--logo-mono)" />
        </svg>
      );

    case "aider":
      return (
        <svg
          width={size}
          height={size}
          viewBox="0 0 24 24"
          fill="none"
          aria-label={label}
          className="shrink-0"
        >
          <path
            d="M5 17L10 12L5 7"
            stroke="#38BDF8"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
          <line
            x1="12.5"
            y1="17"
            x2="19"
            y2="17"
            stroke="var(--logo-mono)"
            strokeWidth="2"
            strokeLinecap="round"
          />
        </svg>
      );

    default: {
      const glyph = label.slice(0, 1).toUpperCase() || "A";
      return (
        <svg
          width={size}
          height={size}
          viewBox="0 0 24 24"
          fill="none"
          aria-label={label}
          className="shrink-0"
        >
          <rect
            x="3"
            y="3"
            width="18"
            height="18"
            rx="4"
            stroke="var(--logo-mono-mid)"
            strokeWidth="1.6"
          />
          <text
            x="12"
            y="15.8"
            textAnchor="middle"
            fill="var(--logo-mono)"
            fontSize="11"
            fontFamily="var(--font-mono)"
            fontWeight="600"
          >
            {glyph}
          </text>
        </svg>
      );
    }
  }
}

/* ---------- Minimalist 1.6px Monochrome Utility Icons ---------- */

interface IconProps {
  size?: number;
  className?: string;
}

export function JumpIcon({ size = 13, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <path d="M7 17 17 7" />
      <path d="M7 7h10v10" />
    </svg>
  );
}

export function PinIcon({ size = 13, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <path d="M12 17v5" />
      <path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V16a1 1 0 0 0 1 1h12a1 1 0 0 0 1-1v-.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z" />
    </svg>
  );
}

export function BellOffIcon({ size = 13, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <path d="M8.7 3A6 6 0 0 1 18 8a21.3 21.3 0 0 0 .6 5" />
      <path d="M17 17H3s3-2 3-9a4.67 4.67 0 0 1 .3-1.7" />
      <path d="M10.3 21a1.94 1.94 0 0 0 3.4 0" />
      <line x1="2" y1="2" x2="22" y2="22" />
    </svg>
  );
}

export function BellIcon({ size = 13, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <path d="M6 8a6 6 0 0 1 12 0c0 7 3 9 3 9H3s3-2 3-9" />
      <path d="M10.3 21a1.94 1.94 0 0 0 3.4 0" />
    </svg>
  );
}

export function CheckIcon({ size = 13, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.1" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <path d="M5 12.5l4.8 4.8L19.5 7.5" />
    </svg>
  );
}

export function CircleOutlineIcon({ size = 11, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true" className={className}>
      <circle cx="12" cy="12" r="7" />
    </svg>
  );
}

export function CopyIcon({ size = 13, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <rect x="9" y="9" width="13" height="13" rx="2" />
      <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" />
    </svg>
  );
}

export function ArchiveIcon({ size = 13, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <rect x="3" y="4" width="18" height="4" rx="1" />
      <path d="M5 8v10a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8" />
      <line x1="10" y1="12" x2="14" y2="12" />
    </svg>
  );
}

export function TrashIcon({ size = 13, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.65" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <path d="M3 6h18" />
      <path d="M8 6V4h8v2" />
      <path d="M6 6l1 14a2 2 0 0 0 2 2h6a2 2 0 0 0 2-2l1-14" />
    </svg>
  );
}

export function NoteIcon({ size = 12, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <path d="M12 20h9" />
      <path d="M16.5 3.5a2.12 2.12 0 1 1 3 3L7 19l-4 1 1-4Z" />
    </svg>
  );
}

export function SearchIcon({ size = 13, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <circle cx="11" cy="11" r="7" />
      <path d="m20 20-3.5-3.5" />
    </svg>
  );
}

export function ChevronDownIcon({ size = 12, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <path d="m6 9 6 6 6-6" />
    </svg>
  );
}

export function CloseIcon({ size = 12, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" aria-hidden="true" className={className}>
      <path d="M18 6 6 18" />
      <path d="m6 6 12 12" />
    </svg>
  );
}

export function RefreshIcon({ size = 12, className = "" }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.75" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true" className={className}>
      <path d="M21 12a9 9 0 0 0-9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" />
      <path d="M3 3v5h5" />
      <path d="M3 12a9 9 0 0 0 9 9 9.75 9.75 0 0 0 6.74-2.74L21 16" />
      <path d="M16 16h5v5" />
    </svg>
  );
}

export function PillCapsuleIcon({
  size = 13,
  hidden = false,
  className = "",
}: IconProps & { hidden?: boolean }) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.75"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={className}
    >
      <rect x="2.5" y="7" width="19" height="10" rx="5" />
      <circle cx="8" cy="12" r="1.8" fill="currentColor" stroke="none" />
      <line x1="12.5" y1="12" x2="17" y2="12" />
      {hidden && <line x1="4" y1="20" x2="20" y2="4" />}
    </svg>
  );
}

export function MaximizeIcon({ size = 13, className = "" }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={className}
    >
      <polyline points="15 3 21 3 21 9" />
      <polyline points="9 21 3 21 3 15" />
      <line x1="21" y1="3" x2="14" y2="10" />
      <line x1="3" y1="21" x2="10" y2="14" />
    </svg>
  );
}

export function RestoreIcon({ size = 13, className = "" }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.8"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={className}
    >
      <polyline points="4 14 10 14 10 20" />
      <polyline points="20 10 14 10 14 4" />
      <line x1="14" y1="10" x2="21" y2="3" />
      <line x1="3" y1="21" x2="10" y2="14" />
    </svg>
  );
}

export function ResizeGripIcon({ size = 11, className = "" }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.4"
      strokeLinecap="round"
      aria-hidden="true"
      className={className}
    >
      <line x1="14" y1="6" x2="6" y2="14" />
      <line x1="14" y1="10" x2="10" y2="14" />
    </svg>
  );
}

export function SubagentBranchIcon({ size = 11, className = "" }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 16 16"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={className}
    >
      <path d="M4.5 2.5v6.5a2 2 0 0 0 2 2h6" />
      <polyline points="10 8.5 12.5 11 10 13.5" />
    </svg>
  );
}

export function SparklesIcon({ size = 12, className = "" }: IconProps) {
  return (
    <svg
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.75"
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={className}
    >
      <path d="M12 3l1.9 5.1L19 10l-5.1 1.9L12 17l-1.9-5.1L5 10l5.1-1.9L12 3z" />
      <path d="M19 15l.9 2.1L22 18l-2.1.9L19 21l-.9-2.1L16 18l2.1-.9L19 15z" />
    </svg>
  );
}
