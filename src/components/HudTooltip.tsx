import {
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
  type ReactNode,
} from "react";
import { createPortal } from "react-dom";

export function HudTooltip({
  content,
  children,
  delayMs = 120,
  placement = "top",
  disabled = false,
  className = "",
}: {
  content: ReactNode;
  children: ReactNode;
  delayMs?: number;
  placement?: "top" | "bottom";
  disabled?: boolean;
  className?: string;
}) {
  const triggerRef = useRef<HTMLSpanElement | null>(null);
  const tipRef = useRef<HTMLDivElement | null>(null);
  const timerRef = useRef<number | null>(null);
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState<{ left: number; top: number; actualPlacement: "top" | "bottom" } | null>(null);

  const clearTimer = () => {
    if (timerRef.current !== null) {
      window.clearTimeout(timerRef.current);
      timerRef.current = null;
    }
  };

  useEffect(() => clearTimer, []);

  useEffect(() => {
    if (disabled && open) {
      clearTimer();
      setOpen(false);
    }
  }, [disabled, open]);

  useLayoutEffect(() => {
    if (!open || !triggerRef.current || !tipRef.current) return;
    const rect = triggerRef.current.getBoundingClientRect();
    const tipRect = tipRef.current.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const pad = 8;
    const gap = 7;

    let actualPlacement: "top" | "bottom" = placement;
    if (placement === "top" && rect.top - tipRect.height - gap < pad) {
      actualPlacement = "bottom";
    } else if (placement === "bottom" && rect.bottom + tipRect.height + gap > vh - pad) {
      actualPlacement = "top";
    }

    const top =
      actualPlacement === "top"
        ? Math.max(pad, rect.top - tipRect.height - gap)
        : Math.min(vh - tipRect.height - pad, rect.bottom + gap);

    const rawLeft = rect.left + rect.width / 2 - tipRect.width / 2;
    const left = Math.max(pad, Math.min(vw - tipRect.width - pad, rawLeft));

    setPos({ left, top, actualPlacement });
  }, [open, placement, content]);

  const handleEnter = () => {
    if (disabled || !content) return;
    clearTimer();
    if (delayMs <= 0) {
      setOpen(true);
    } else {
      timerRef.current = window.setTimeout(() => {
        setOpen(true);
      }, delayMs);
    }
  };

  const handleLeave = () => {
    clearTimer();
    setOpen(false);
    setPos(null);
  };

  useEffect(() => {
    if (!open) return;
    const dismiss = () => {
      clearTimer();
      setOpen(false);
      setPos(null);
    };
    window.addEventListener("scroll", dismiss, true);
    window.addEventListener("blur", dismiss);
    return () => {
      window.removeEventListener("scroll", dismiss, true);
      window.removeEventListener("blur", dismiss);
    };
  }, [open]);

  return (
    <span
      ref={triggerRef}
      onMouseEnter={handleEnter}
      onMouseLeave={handleLeave}
      onMouseDown={handleLeave}
      className={`inline-flex ${className}`}
    >
      {children}
      {open &&
        content &&
        createPortal(
          <div
            ref={tipRef}
            role="tooltip"
            className="hud-tooltip pointer-events-none fixed z-[9999] max-w-[260px] rounded-md px-2 py-1 text-[10.5px] leading-snug"
            data-placement={pos?.actualPlacement ?? placement}
            style={{
              left: pos ? `${pos.left}px` : "-9999px",
              top: pos ? `${pos.top}px` : "-9999px",
              opacity: pos ? 1 : 0,
              background: "var(--shell-solid)",
              border: "1px solid var(--rim)",
              color: "var(--ink)",
              boxShadow: "0 8px 22px rgba(0, 0, 0, 0.36)",
            }}
          >
            {content}
          </div>,
          document.body,
        )}
    </span>
  );
}
