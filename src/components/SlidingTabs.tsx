import { useLayoutEffect, useRef, useState } from "react";

export interface TabOption<T extends string> {
  id: T;
  label: string;
  badge?: number | string | null;
}

export function SlidingTabBar<T extends string>({
  items,
  activeId,
  onChange,
}: {
  items: readonly TabOption<T>[];
  activeId: T;
  onChange: (id: T) => void;
}) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const itemRefs = useRef<Record<string, HTMLButtonElement | null>>({});
  const [ink, setInk] = useState<{ left: number; width: number } | null>(null);

  const itemsSignature = items
    .map((it) => `${it.id}:${it.label}:${it.badge ?? ""}`)
    .join("|");

  useLayoutEffect(() => {
    const update = () => {
      const el = itemRefs.current[activeId];
      if (!el) return;
      const left = el.offsetLeft;
      const width = el.offsetWidth;
      setInk((prev) =>
        prev && prev.left === left && prev.width === width ? prev : { left, width },
      );
    };
    update();
    const ro =
      typeof ResizeObserver !== "undefined" && containerRef.current
        ? new ResizeObserver(update)
        : null;
    if (ro && containerRef.current) {
      ro.observe(containerRef.current);
      const activeEl = itemRefs.current[activeId];
      if (activeEl) ro.observe(activeEl);
    }
    return () => ro?.disconnect();
  }, [activeId, itemsSignature]);

  return (
    <div ref={containerRef} className="relative flex h-full items-center gap-4">
      {items.map((item) => {
        const active = item.id === activeId;
        return (
          <button
            key={item.id}
            ref={(node) => {
              itemRefs.current[item.id] = node;
            }}
            type="button"
            onClick={() => onChange(item.id)}
            className="hud-tab-btn text-hud-sm relative flex h-full cursor-pointer items-center gap-1 px-0.5"
            style={{
              color: active ? "var(--ink)" : "var(--ink-2)",
              fontWeight: active ? 600 : 400,
            }}
          >
            <span>{item.label}</span>
            {item.badge !== undefined && item.badge !== null && (
              <span
                className="font-mono-tabular text-hud-2xs rounded px-1 py-px"
                style={{
                  background: active ? "var(--accent-soft)" : "var(--well)",
                  color: active ? "var(--accent)" : "var(--ink-3)",
                }}
              >
                {item.badge}
              </span>
            )}
          </button>
        );
      })}
      {ink && (
        <span
          aria-hidden="true"
          className="hud-sliding-inkbar pointer-events-none absolute bottom-0 left-0 h-[2px] rounded-full"
          style={{
            width: `${ink.width}px`,
            transform: `translate3d(${ink.left}px, 0, 0)`,
            background: "var(--accent)",
          }}
        />
      )}
    </div>
  );
}

export function SlidingSegmented<T extends string | number>({
  items,
  value,
  onChange,
  size = "sm",
}: {
  items: readonly { id: T; label: string }[];
  value: T;
  onChange: (id: T) => void;
  size?: "xs" | "sm";
}) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const itemRefs = useRef<Record<string, HTMLButtonElement | null>>({});
  const [thumb, setThumb] = useState<{ left: number; width: number } | null>(null);

  const itemsSignature = items
    .map((it) => `${String(it.id)}:${it.label}`)
    .join("|");

  useLayoutEffect(() => {
    const update = () => {
      const el = itemRefs.current[String(value)];
      if (!el) return;
      const left = el.offsetLeft;
      const width = el.offsetWidth;
      setThumb((prev) =>
        prev && prev.left === left && prev.width === width ? prev : { left, width },
      );
    };
    update();
    const ro =
      typeof ResizeObserver !== "undefined" && containerRef.current
        ? new ResizeObserver(update)
        : null;
    if (ro && containerRef.current) {
      ro.observe(containerRef.current);
      const activeEl = itemRefs.current[String(value)];
      if (activeEl) ro.observe(activeEl);
    }
    return () => ro?.disconnect();
  }, [value, itemsSignature]);

  const btnHeight =
    size === "xs"
      ? "h-6 px-2.5 text-hud-2xs"
      : "h-7 px-3 text-hud-xs";

  return (
    <div
      ref={containerRef}
      className="relative inline-flex shrink-0 rounded-md p-0.5"
      style={{
        background: "var(--well)",
        border: "1px solid var(--hairline)",
      }}
    >
      {thumb && (
        <span
          aria-hidden="true"
          className="hud-sliding-thumb pointer-events-none absolute bottom-0.5 top-0.5 left-0 rounded"
          style={{
            width: `${thumb.width}px`,
            transform: `translate3d(${thumb.left}px, 0, 0)`,
            background: "var(--hover)",
            boxShadow: "inset 0 0 0 1px var(--hairline)",
          }}
        />
      )}
      {items.map((item) => {
        const active = item.id === value;
        return (
          <button
            key={String(item.id)}
            ref={(node) => {
              itemRefs.current[String(item.id)] = node;
            }}
            type="button"
            onClick={() => onChange(item.id)}
            className={`relative z-10 cursor-pointer rounded transition-colors ${btnHeight}`}
            style={{
              color: active ? "var(--ink)" : "var(--ink-2)",
              fontWeight: active ? 600 : 400,
            }}
          >
            {item.label}
          </button>
        );
      })}
    </div>
  );
}
