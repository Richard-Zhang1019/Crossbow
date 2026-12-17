import { useState, type ReactElement, type ReactNode } from "react";
import { Popover } from "@base-ui/react/popover";
import { ButtonBase } from "@/components/Button";
import "./PopoverPanel.css";
export default function PopoverPanel({
  label,
  trigger,
  children,
  onOpen,
  open: controlledOpen,
  onOpenChange,
  panelId,
  triggerAriaLabel,
  className = "",
}: {
  label: string;
  trigger: ReactElement;
  children: (close: () => void) => ReactNode;
  onOpen?: () => void;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  panelId?: string;
  triggerAriaLabel?: string;
  className?: string;
}) {
  const [uncontrolledOpen, setUncontrolledOpen] = useState(false),
    [instant, setInstant] = useState(false);
  const open = controlledOpen ?? uncontrolledOpen;
  const setOpen = (next: boolean) => {
    if (controlledOpen === undefined) setUncontrolledOpen(next);
    onOpenChange?.(next);
    if (next) onOpen?.();
  };
  const existingLabel = (trigger.props as { "aria-label"?: string })["aria-label"];
  return (
    <Popover.Root open={open} onOpenChange={setOpen} modal={false}>
      <Popover.Trigger
        render={trigger}
        aria-label={triggerAriaLabel ?? existingLabel ?? label}
        onKeyDown={() => setInstant(true)}
        onPointerDown={() => setInstant(false)}
      />
      <Popover.Portal>
        <Popover.Positioner
          side="bottom"
          align="end"
          sideOffset={8}
          collisionPadding={12}
          className="cb-popover-positioner"
        >
          <Popover.Popup
            id={panelId}
            aria-label={label}
            className={`cb-popover-panel ${className}`}
            data-instant={instant || undefined}
          >
            {children(() => setOpen(false))}
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  );
}
export function HelpPopover({ label, children }: { label: string; children: ReactNode }) {
  return (
    <PopoverPanel label={label} trigger={<ButtonBase className="cb-help-button">?</ButtonBase>}>
      {() => <div className="cb-help-copy">{children}</div>}
    </PopoverPanel>
  );
}
