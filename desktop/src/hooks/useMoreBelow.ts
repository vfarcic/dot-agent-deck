import { useCallback, useEffect, useRef, useState, type RefObject } from "react";

/**
 * Whether a scroller holds more than it shows, and whether some of that is
 * still below: read when it mounts, scrolls or changes size, and whenever
 * `content` changes.
 */
export function useMoreBelow(content: unknown): { ref: RefObject<HTMLDivElement | null>; overflows: boolean; moreBelow: boolean; measure: () => void } {
  const ref = useRef<HTMLDivElement>(null);
  const [overflows, setOverflows] = useState(false);
  const [moreBelow, setMoreBelow] = useState(false);
  const measure = useCallback(() => {
    const node = ref.current;
    if (!node) return;
    /* A pixel's slack: scrollTop is fractional on a scaled display. */
    setOverflows(node.scrollHeight - node.clientHeight > 1);
    setMoreBelow(node.scrollHeight - node.clientHeight - node.scrollTop > 1);
  }, []);
  useEffect(() => {
    measure();
    const node = ref.current;
    if (!node || typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [content, measure]);
  return { ref, overflows, moreBelow, measure };
}
