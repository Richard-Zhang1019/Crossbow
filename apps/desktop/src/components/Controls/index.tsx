import {
  createContext,
  forwardRef,
  useContext,
  useId,
  useState,
  type InputHTMLAttributes,
  type ReactNode,
  type TextareaHTMLAttributes,
  type ButtonHTMLAttributes,
} from "react";
import { ButtonBase } from "@/components/Button";
import { Icon } from "@/components/Icon";
import "./Controls.css";
const ControlLabel = createContext<{ label: string; hint?: string } | null>(null);
function mergeAriaIds(...values: (string | undefined)[]): string | undefined {
  const seen = new Set<string>();
  for (const value of values) {
    if (!value) continue;
    for (const token of value.trim().split(/\s+/)) {
      if (token) seen.add(token);
    }
  }
  return seen.size ? [...seen].join(" ") : undefined;
}
export function ControlRow({
  id,
  label,
  hint,
  children,
}: {
  id?: string;
  label: string;
  hint?: string;
  children?: ReactNode;
}) {
  const labelId = useId(),
    hintId = useId();
  return (
    <ControlLabel.Provider value={{ label: labelId, hint: hint ? hintId : undefined }}>
      <div id={id} className="cb-setting-row cb-control-row" role="group" aria-label={label}>
        <div>
          <div id={labelId}>{label}</div>
          {hint && (
            <p id={hintId} title={hint} className="cb-setting-hint">
              {hint}
            </p>
          )}
        </div>
        {children}
      </div>
    </ControlLabel.Provider>
  );
}
export const Input = forwardRef<HTMLInputElement, InputHTMLAttributes<HTMLInputElement>>(
  function Input(
    {
      className = "",
      "aria-labelledby": ariaLabelledBy,
      "aria-describedby": ariaDescribedBy,
      ...rest
    },
    ref,
  ) {
    const field = useContext(ControlLabel);
    return (
      <input
        {...rest}
        aria-labelledby={ariaLabelledBy ?? (rest["aria-label"] ? undefined : field?.label)}
        aria-describedby={mergeAriaIds(field?.hint, ariaDescribedBy)}
        ref={ref}
        className={`cb-input cb-text-input cb-selectable ${className}`}
      />
    );
  },
);
export const Textarea = forwardRef<
  HTMLTextAreaElement,
  TextareaHTMLAttributes<HTMLTextAreaElement>
>(function Textarea(
  {
    className = "",
    "aria-labelledby": ariaLabelledBy,
    "aria-describedby": ariaDescribedBy,
    ...rest
  },
  ref,
) {
  const field = useContext(ControlLabel);
  return (
    <textarea
      {...rest}
      aria-labelledby={ariaLabelledBy ?? (rest["aria-label"] ? undefined : field?.label)}
      aria-describedby={mergeAriaIds(field?.hint, ariaDescribedBy)}
      ref={ref}
      className={`cb-input cb-textarea cb-selectable ${className}`}
    />
  );
});
export const SearchField = forwardRef<
  HTMLInputElement,
  InputHTMLAttributes<HTMLInputElement> & { label: string }
>(function SearchField({ label, className = "", ...props }, ref) {
  return (
    <label className={`cb-input-shell ${className}`}>
      <Icon name="search" size={15} />
      <input {...props} ref={ref} aria-label={label} className="cb-input-inner cb-selectable" />
    </label>
  );
});
export function Switch({
  checked,
  onChange,
  size = "default",
  className = "",
  disabled,
  "aria-labelledby": ariaLabelledBy,
  "aria-describedby": ariaDescribedBy,
  ...rest
}: Omit<ButtonHTMLAttributes<HTMLButtonElement>, "onChange"> & {
  checked: boolean;
  onChange: (value: boolean) => void;
  size?: "default" | "compact";
}) {
  const field = useContext(ControlLabel);
  const [instant, setInstant] = useState(false);
  return (
    <ButtonBase
      {...rest}
      role="switch"
      aria-checked={checked}
      aria-labelledby={ariaLabelledBy ?? (rest["aria-label"] ? undefined : field?.label)}
      aria-describedby={mergeAriaIds(field?.hint, ariaDescribedBy)}
      disabled={disabled}
      className={`cb-toggle cb-switch ${checked ? "on" : ""} ${className}`}
      data-size={size}
      data-instant={instant || undefined}
      onKeyDown={(e) => {
        setInstant(true);
        rest.onKeyDown?.(e);
      }}
      onPointerDown={(e) => {
        setInstant(false);
        rest.onPointerDown?.(e);
      }}
      onClick={(event) => {
        rest.onClick?.(event);
        if (!event.defaultPrevented) onChange(!checked);
      }}
    />
  );
}
