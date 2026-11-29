import { useEffect, useRef, useState } from "react";

import { INSTANCE_TYPES, instanceTypeLabel, type InstanceType } from "../instanceTypes";

type Props = {
  type: InstanceType;
  onChange: (next: InstanceType) => void;
  onLaunch: () => void;
  disabled?: boolean;
};

/**
 * The launch button with an attached instance-type dropdown.
 *
 * The main button launches immediately with the current type; the arrow only
 * picks which type that is. The choice is the caller's to persist — this
 * component is presentational so the same setting can be read by other launch
 * buttons elsewhere in the view.
 */
export function LaunchButton({ type, onChange, onLaunch, disabled }: Props) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) {
      return;
    }
    function onPointer(event: PointerEvent) {
      if (!rootRef.current?.contains(event.target as Node)) {
        setOpen(false);
      }
    }
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape") {
        setOpen(false);
      }
    }
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  return (
    <div className="launch-split" ref={rootRef}>
      <button
        type="button"
        className="primary launch-main"
        disabled={disabled}
        title={`Open a new ${instanceTypeLabel(type).toLowerCase()} instance`}
        onClick={onLaunch}
      >
        Open {instanceTypeLabel(type)}
      </button>
      <button
        type="button"
        className={open ? "primary launch-caret on" : "primary launch-caret"}
        aria-label={`Instance type: ${instanceTypeLabel(type)}`}
        aria-expanded={open}
        aria-haspopup="listbox"
        disabled={disabled}
        onClick={() => setOpen((value) => !value)}
      >
        <span aria-hidden="true">▾</span>
      </button>
      {open ? (
        <div className="launch-menu" role="listbox" aria-label="Instance type">
          {INSTANCE_TYPES.map((entry) => (
            <button
              key={entry.id}
              type="button"
              role="option"
              aria-selected={entry.id === type}
              className={entry.id === type ? "on" : undefined}
              onClick={() => {
                onChange(entry.id);
                setOpen(false);
              }}
            >
              {entry.label}
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}
