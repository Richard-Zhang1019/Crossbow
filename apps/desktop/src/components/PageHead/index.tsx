import type { ReactNode } from "react";

/** Shared workspace header: title on the left, page-level controls on the right. */
export function PageHead({
  title,
  meta,
  children,
  className = "",
}: {
  title: string;
  meta?: string;
  children?: ReactNode;
  className?: string;
}) {
  return (
    <header className={["cb-page-head", className].filter(Boolean).join(" ")}>
      <div className="cb-page-heading">
        <h1>{title}</h1>
        {meta && <p>{meta}</p>}
      </div>
      {children && <div className="cb-page-actions">{children}</div>}
    </header>
  );
}
