import type { ReactNode } from "react";
import { Icon } from "@/components/Icon";
import "./EmptyState.css";

export type EmptyStateVariant = "plain" | "card" | "compact" | "inline";

/** Shared empty/loading/error placeholder across lists, tables, and workspaces. */
export function EmptyState({
  icon,
  iconSize = 24,
  title,
  headingLevel = 2,
  description,
  action,
  variant = "plain",
  role,
  busy,
  className = "",
}: {
  icon?: string;
  iconSize?: number;
  title?: ReactNode;
  headingLevel?: 2 | 3;
  description?: ReactNode;
  action?: ReactNode;
  variant?: EmptyStateVariant;
  role?: "status" | "alert";
  busy?: boolean;
  className?: string;
}) {
  const Heading = headingLevel === 3 ? "h3" : "h2";
  return (
    <div
      className={["cb-empty", className].filter(Boolean).join(" ")}
      data-variant={variant}
      role={role}
      aria-busy={busy || undefined}
    >
      {icon && <Icon name={icon} size={iconSize} />}
      {title && <Heading className="cb-empty-title">{title}</Heading>}
      {description && <p className="cb-empty-description">{description}</p>}
      {action && <div className="cb-empty-action">{action}</div>}
    </div>
  );
}
