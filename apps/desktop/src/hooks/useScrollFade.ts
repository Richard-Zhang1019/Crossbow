import { useCallback, useEffect, useRef } from "react";

export type ScrollMetrics = {
  scrollHeight: number;
  scrollTop: number;
  clientHeight: number;
};

/** Returns true when content extends more than 2px below the visible viewport. */
export function hasBottomOverflow({
  scrollHeight,
  scrollTop,
  clientHeight,
}: ScrollMetrics): boolean {
  return scrollHeight - scrollTop - clientHeight > 2;
}

/**
 * Toggles `data-scroll-fade-bottom="true"` on a scroll container whenever more
 * content remains below the fold. Pair with the `.cb-scroll-fade` class.
 */
export function useScrollFade<T extends HTMLElement = HTMLDivElement>() {
  const nodeRef = useRef<T | null>(null);
  const cleanupRef = useRef<(() => void) | null>(null);

  const attach = useCallback((node: T | null) => {
    cleanupRef.current?.();
    cleanupRef.current = null;
    nodeRef.current = node;
    if (!node) return;

    const update = () => {
      if (hasBottomOverflow(node)) {
        node.dataset.scrollFadeBottom = "true";
      } else {
        delete node.dataset.scrollFadeBottom;
      }
    };

    update();
    node.addEventListener("scroll", update, { passive: true });
    const resizeObserver =
      typeof ResizeObserver !== "undefined" ? new ResizeObserver(update) : null;
    resizeObserver?.observe(node);
    const mutationObserver =
      typeof MutationObserver !== "undefined" ? new MutationObserver(update) : null;
    mutationObserver?.observe(node, { childList: true, subtree: true });

    cleanupRef.current = () => {
      node.removeEventListener("scroll", update);
      resizeObserver?.disconnect();
      mutationObserver?.disconnect();
      delete node.dataset.scrollFadeBottom;
    };
  }, []);

  useEffect(() => {
    return () => {
      cleanupRef.current?.();
      cleanupRef.current = null;
    };
  }, []);

  return attach;
}
