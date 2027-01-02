import { useEffect, useLayoutEffect, useRef, useState } from "react";
import type { ReactNode } from "react";

// ECG waveform conduit: path-following optical signal across segment A -> core -> segment B.
// Traffic frames normally arrive every second. A short grace period avoids
// restarting the CSS timeline for brief zero-rate frames; stale streams expire.
const TRAFFIC_FRESH_MS = 4000;

function buildEcgPath(width: number): string {
  const y = 14;
  if (width < 44) return `M 0 ${y} L ${width.toFixed(1)} ${y}`;
  const cx = width / 2;
  return [
    `M 0 ${y}`,
    `L ${(cx - 13).toFixed(1)} ${y}`,
    `L ${(cx - 10.5).toFixed(1)} ${(y - 2.2).toFixed(1)}`,
    `L ${(cx - 8.2).toFixed(1)} ${y}`,
    `L ${(cx - 5.5).toFixed(1)} ${y}`,
    `L ${(cx - 3.8).toFixed(1)} ${(y + 3.2).toFixed(1)}`,
    `L ${(cx - 1.2).toFixed(1)} ${(y - 10.5).toFixed(1)}`,
    `L ${(cx + 1.4).toFixed(1)} ${(y + 8.5).toFixed(1)}`,
    `L ${(cx + 3.6).toFixed(1)} ${y}`,
    `L ${(cx + 6.2).toFixed(1)} ${y}`,
    `L ${(cx + 8.5).toFixed(1)} ${(y - 2.2).toFixed(1)}`,
    `L ${(cx + 11).toFixed(1)} ${y}`,
    `L ${width.toFixed(1)} ${y}`,
  ].join(" ");
}

export function ConnectionTrack({
  segment,
  state,
}: {
  segment: "a" | "b";
  state?: "ok" | "warn" | "bad" | "idle";
}) {
  const ref = useRef<HTMLSpanElement>(null);
  const [width, setWidth] = useState(0);

  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const measure = () => {
      const next = Math.round(el.getBoundingClientRect().width);
      if (next > 0) setWidth((cur) => (cur === next ? cur : next));
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const d = width > 0 ? buildEcgPath(width) : "";

  return (
    <span
      ref={ref}
      className={`cb-route-line cb-route-line-${segment}`}
      data-route-segment
      data-state={state}
      aria-hidden="true"
    >
      {width > 0 && (
        <svg
          className="cb-ecg-svg"
          width={width}
          height={28}
          viewBox={`0 0 ${width} 28`}
          fill="none"
          aria-hidden="true"
          focusable="false"
        >
          <path
            className="cb-ecg-base"
            d={d}
            strokeWidth="1"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
          <path
            className={`cb-ecg-glow cb-ecg-seg-${segment}`}
            d={d}
            pathLength={100}
            strokeWidth="2.4"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
          <path
            className={`cb-ecg-pulse cb-ecg-seg-${segment}`}
            d={d}
            pathLength={100}
            strokeWidth="1.35"
            strokeLinecap="round"
            strokeLinejoin="round"
          />
        </svg>
      )}
    </span>
  );
}

export function ConnectionFlow({
  enabled,
  lastTrafficAt,
  children,
}: {
  enabled: boolean;
  lastTrafficAt: number;
  children: ReactNode;
}) {
  const [recentTraffic, setRecentTraffic] = useState(false);
  const [hidden, setHidden] = useState(() => document.hidden);

  useEffect(() => {
    const remaining = lastTrafficAt + TRAFFIC_FRESH_MS - Date.now();
    if (!enabled || !lastTrafficAt || remaining <= 0) {
      setRecentTraffic(false);
      return;
    }
    setRecentTraffic(true);
    const timer = window.setTimeout(() => setRecentTraffic(false), remaining);
    return () => window.clearTimeout(timer);
  }, [enabled, lastTrafficAt]);

  useEffect(() => {
    const onVisibility = () => setHidden(document.hidden);
    document.addEventListener("visibilitychange", onVisibility);
    return () => document.removeEventListener("visibilitychange", onVisibility);
  }, []);

  return (
    <div
      className="cb-route-flow"
      data-transferring={enabled && recentTraffic}
      data-paused={hidden}
    >
      {children}
    </div>
  );
}
