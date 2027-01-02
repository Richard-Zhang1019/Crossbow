import { ButtonBase } from "@/components/Button";
import { fitGrid, fitRowHeight } from "./fitGrid";
import "./FitItems.css";
import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { useT } from "@/i18n/i18n";

/** Paginate finite option lists instead of adding a second page scrollbar. */
export default function FitItems<T>({
  items,
  render,
  rowHeight = 64,
  minWidth = 0,
  maxColumns = 1,
  label,
  maxRowHeight,
  maxRows,
}: {
  items: T[];
  render: (item: T) => ReactNode;
  rowHeight?: number;
  minWidth?: number;
  maxColumns?: number;
  label: string;
  maxRowHeight?: number;
  maxRows?: number;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [size, setSize] = useState({ width: 0, height: 0 });
  const [page, setPage] = useState(0);
  const t = useT();
  useLayoutEffect(() => {
    const update = () => {
      const e = ref.current;
      if (e) setSize({ width: e.clientWidth, height: e.clientHeight });
    };
    const observer = new ResizeObserver(update);
    if (ref.current) observer.observe(ref.current);
    update();
    return () => observer.disconnect();
  }, []);
  const { columns, rows, count, pages } = fitGrid(
    size.width,
    size.height,
    items.length,
    minWidth,
    maxColumns,
    rowHeight,
    maxRows,
  );
  // 窗口变小、每页条数变少时页码跟着回落；否则之后再变大时会跳回原来的页码。
  useEffect(() => {
    setPage((current) => Math.min(current, Math.max(0, pages - 1)));
  }, [pages]);
  const active = Math.min(page, pages - 1);
  const pageItems = items.slice(active * count, (active + 1) * count);
  const visibleRows = Math.max(1, Math.ceil(pageItems.length / columns));
  const height =
    maxRowHeight === undefined
      ? rowHeight
      : fitRowHeight(size.height, rowHeight, maxRowHeight, rows, pages, visibleRows);
  return (
    <section
      ref={ref}
      className={`cb-fit-items ${maxRowHeight !== undefined ? "cb-fit-adaptive" : ""}`}
      aria-label={label}
    >
      <div
        className="cb-fit-cells"
        style={{
          gridTemplateColumns: `repeat(${columns},minmax(0,1fr))`,
          gridAutoRows: height,
        }}
      >
        {pageItems.map(render)}
      </div>
      {pages > 1 && (
        <nav className="cb-fit-pager" aria-label={label}>
          <ButtonBase
            disabled={active === 0}
            onClick={() => setPage(active - 1)}
            aria-label={t("studio.previous")}
          >
            ‹
          </ButtonBase>
          <span>
            {active + 1} / {pages}
          </span>
          <ButtonBase
            disabled={active + 1 >= pages}
            onClick={() => setPage(active + 1)}
            aria-label={t("studio.next")}
          >
            ›
          </ButtonBase>
        </nav>
      )}
    </section>
  );
}
