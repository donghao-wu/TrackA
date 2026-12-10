const INTERACTIVE_SELECTOR =
  "button, [role='button'], .hud-btn, .hud-icon-btn, .hud-chip, .hud-row-interactive, .hud-tab-btn, .usage-bar-col";

export interface NativeHoverPayload {
  hovered: boolean;
  x: number;
  y: number;
}

/**
 * Bridges native macOS CGEvent cursor coordinates into DOM hover state (`data-native-hover`)
 * and optional React `mouseover`/`mouseout` delegation when `WKWebView` sits inside an
 * inactive `NonactivatingPanel` (`!NSApp.isActive`).
 */
export function createNativeHoverController(options: {
  dispatchMouseEvents?: boolean;
}) {
  let lastLeaf: Element | null = null;
  let lastInteractive: Element | null = null;

  const setInteractive = (next: Element | null) => {
    if (lastInteractive === next) return;
    if (lastInteractive) {
      lastInteractive.removeAttribute("data-native-hover");
    }
    if (next) {
      next.setAttribute("data-native-hover", "true");
    }
    lastInteractive = next;
  };

  const update = (x: number, y: number) => {
    const leaf = document.elementFromPoint(x, y);
    const interactive = leaf ? leaf.closest(INTERACTIVE_SELECTOR) : null;
    setInteractive(interactive);

    if (options.dispatchMouseEvents) {
      if (leaf !== lastLeaf) {
        if (lastLeaf && lastLeaf.isConnected) {
          lastLeaf.dispatchEvent(
            new MouseEvent("mouseout", {
              bubbles: true,
              cancelable: true,
              clientX: x,
              clientY: y,
              relatedTarget: leaf,
            }),
          );
          if (typeof PointerEvent !== "undefined") {
            lastLeaf.dispatchEvent(
              new PointerEvent("pointerout", {
                bubbles: true,
                cancelable: true,
                clientX: x,
                clientY: y,
                relatedTarget: leaf,
              }),
            );
          }
        }
        if (leaf) {
          leaf.dispatchEvent(
            new MouseEvent("mouseover", {
              bubbles: true,
              cancelable: true,
              clientX: x,
              clientY: y,
              relatedTarget: lastLeaf,
            }),
          );
          if (typeof PointerEvent !== "undefined") {
            leaf.dispatchEvent(
              new PointerEvent("pointerover", {
                bubbles: true,
                cancelable: true,
                clientX: x,
                clientY: y,
                relatedTarget: lastLeaf,
              }),
            );
          }
        }
        lastLeaf = leaf;
      }
      if (leaf) {
        leaf.dispatchEvent(
          new MouseEvent("mousemove", {
            bubbles: true,
            cancelable: true,
            clientX: x,
            clientY: y,
          }),
        );
      }
    }
  };

  const clear = () => {
    setInteractive(null);
    if (options.dispatchMouseEvents && lastLeaf) {
      if (lastLeaf.isConnected) {
        lastLeaf.dispatchEvent(
          new MouseEvent("mouseout", {
            bubbles: true,
            cancelable: true,
            clientX: -1,
            clientY: -1,
            relatedTarget: null,
          }),
        );
      }
      lastLeaf = null;
    }
  };

  return { update, clear };
}
