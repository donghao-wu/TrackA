import { useEffect, useState } from "react";

/**
 * Keeps collapsible accordion DOM children mounted during the 210ms CSS
 * `grid-template-rows: 1fr -> 0fr` closing transition, then unmounts them
 * once collapsed so both 60fps collapse animations and low DOM weight hold.
 */
export function useDelayedUnmount(open: boolean, delayMs = 230): boolean {
  const [rendered, setRendered] = useState(open);

  useEffect(() => {
    if (open) {
      setRendered(true);
      return;
    }
    const reduced =
      typeof document !== "undefined" &&
      (document.documentElement.dataset.motion === "off" ||
        window.matchMedia("(prefers-reduced-motion: reduce)").matches);
    const id = window.setTimeout(
      () => setRendered(false),
      reduced ? 0 : delayMs,
    );
    return () => window.clearTimeout(id);
  }, [open, delayMs]);

  return open || rendered;
}
