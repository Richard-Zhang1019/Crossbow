import { Component, Fragment, type ErrorInfo, type ReactNode } from "react";
import { Button } from "@/components/Button";
import { EmptyState } from "@/components/EmptyState";
import { useT } from "@/i18n/i18n";
import { formatError, reportDiagError } from "@/lib/diagLog";

interface InnerProps {
  page: string;
  resetKey: string;
  title: string;
  description: string;
  reloadLabel: string;
  children: ReactNode;
}

interface InnerState {
  failed: boolean;
  attempt: number;
}

class PageErrorBoundaryInner extends Component<InnerProps, InnerState> {
  state: InnerState = { failed: false, attempt: 0 };

  static getDerivedStateFromError(): Pick<InnerState, "failed"> {
    // JavaScript can throw falsy values. The thrown value isn't the failure flag.
    return { failed: true };
  }

  componentDidCatch(error: unknown, info: ErrorInfo) {
    const stack = info.componentStack?.trim();
    const detail = stack ? `${formatError(error)} | componentStack=${stack}` : formatError(error);
    reportDiagError(`page-render:${this.props.page}`, detail);
    // Ensure the startup splash cannot hide the fallback if the initial page crashes.
    window.dispatchEvent(new CustomEvent("cb:boot-ready"));
  }

  componentDidUpdate(prevProps: InnerProps) {
    if (this.state.failed && prevProps.resetKey !== this.props.resetKey) {
      this.setState({ failed: false });
    }
  }

  private reset = () => {
    this.setState((prev) => ({ failed: false, attempt: prev.attempt + 1 }));
  };

  render() {
    if (this.state.failed) {
      return (
        <div className="cb-page-error">
          <EmptyState
            variant="card"
            icon="pulse"
            role="alert"
            title={this.props.title}
            description={this.props.description}
            action={
              <Button variant="primary" onClick={this.reset}>
                {this.props.reloadLabel}
              </Button>
            }
          />
        </div>
      );
    }
    return <Fragment key={this.state.attempt}>{this.props.children}</Fragment>;
  }
}

export function PageErrorBoundary({
  page,
  resetKey,
  children,
}: {
  page: string;
  resetKey: string;
  children: ReactNode;
}) {
  const t = useT();
  return (
    <PageErrorBoundaryInner
      page={page}
      resetKey={resetKey}
      title={t("errorBoundary.title")}
      description={t("errorBoundary.description")}
      reloadLabel={t("errorBoundary.reload")}
    >
      {children}
    </PageErrorBoundaryInner>
  );
}
