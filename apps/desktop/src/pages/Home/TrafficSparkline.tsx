import { fmtBytes } from "@/lib/format";
import { RATE_POINTS } from "./rateHistory";

export function RateValue({ bytes }: { bytes: number }) {
  const [value, unit] = fmtBytes(bytes).split(" ");
  return (
    <p>
      <b>{value}</b>
      <small>{unit}/s</small>
    </p>
  );
}

/** 120 秒同一时间轴；短历史留空，不拉伸已有样本。 */
export function Sparkline({ rates }: { rates: { up: number; down: number }[] }) {
  const W = 640;
  const H = 120;
  const peak = Math.max(1024, ...rates.map((r) => Math.max(r.up, r.down)));
  const stepKB = 10 ** Math.floor(Math.log10(peak / 1024));
  const max = Math.ceil(peak / 1024 / stepKB) * stepKB * 1024;
  const smooth = (key: "up" | "down") => {
    if (rates.length < 2) return "";
    const step = W / (RATE_POINTS - 1);
    const offset = RATE_POINTS - rates.length;
    const pts = rates.map((r, i) => ({
      x: (i + offset) * step,
      y: H - (r[key] / max) * (H - 10) - 4,
    }));
    let d = `M${pts[0].x.toFixed(1)},${pts[0].y.toFixed(1)}`;
    for (let i = 1; i < pts.length; i++) {
      const p0 = pts[i - 1];
      const p1 = pts[i];
      const mx = ((p0.x + p1.x) / 2).toFixed(1);
      d += ` C${mx},${p0.y.toFixed(1)} ${mx},${p1.y.toFixed(1)} ${p1.x.toFixed(1)},${p1.y.toFixed(1)}`;
    }
    return d;
  };
  const upLine = smooth("up");
  return (
    <div className="cb-chart-drawing">
      <div className="cb-chart-axis" aria-hidden="true">
        {[1, 2 / 3, 1 / 3, 0].map((ratio) => (
          <span key={ratio}>
            {new Intl.NumberFormat("en", {
              notation: "compact",
              maximumSignificantDigits: 2,
            }).format((max * ratio) / 1024)}
          </span>
        ))}
      </div>
      <svg
        aria-hidden="true"
        viewBox={`0 0 ${W} ${H}`}
        preserveAspectRatio="none"
        className="cb-traffic-plot"
      >
        <g style={{ stroke: "var(--cb-line)" }}>
          <line x1="0" y1="6" x2={W} y2="6" />
          <line x1="0" y1="42.7" x2={W} y2="42.7" />
          <line x1="0" y1="79.3" x2={W} y2="79.3" />
          <line x1="0" y1="116" x2={W} y2="116" />
        </g>
        {upLine && (
          <>
            <path d={upLine} fill="none" style={{ stroke: "var(--cb-up)" }} strokeWidth="1.6" />
          </>
        )}
        {smooth("down") && (
          <path
            d={smooth("down")}
            fill="none"
            style={{ stroke: "var(--cb-down)" }}
            strokeWidth="1.4"
            opacity=".9"
          />
        )}
      </svg>
    </div>
  );
}
