import { useEffect, useRef, useState, type ReactNode } from "react";

import type { SavedFilter, SortKey } from "../types";

type MenuProps = {
  open: boolean;
  onClose: () => void;
  children: ReactNode;
  label: string;
  pressed: boolean;
  onToggle: () => void;
};

function Menu({ open, onClose, children, label, pressed, onToggle }: MenuProps) {
  const rootRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) {
      return;
    }
    function onPointer(event: PointerEvent) {
      if (!rootRef.current?.contains(event.target as Node)) {
        onClose();
      }
    }
    function onKey(event: KeyboardEvent) {
      if (event.key === "Escape") {
        onClose();
      }
    }
    document.addEventListener("pointerdown", onPointer);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("pointerdown", onPointer);
      document.removeEventListener("keydown", onKey);
    };
  }, [open, onClose]);

  return (
    <div className="menu" ref={rootRef}>
      <button type="button" className={pressed ? "chip on" : "chip"} aria-expanded={open} onClick={onToggle}>
        {label}
      </button>
      {open ? <div className="menu-panel">{children}</div> : null}
    </div>
  );
}

export function SavedMenu({
  filters,
  filtersActive,
  onApply,
  onSave,
  onDelete,
}: {
  filters: SavedFilter[];
  filtersActive: boolean;
  onApply: (filter: SavedFilter) => void;
  onSave: (name: string) => Promise<void>;
  onDelete: (id: number) => Promise<void>;
}) {
  const [open, setOpen] = useState(false);
  const [name, setName] = useState("");
  const [busy, setBusy] = useState(false);

  async function save() {
    const trimmed = name.trim();
    if (!trimmed || busy) {
      return;
    }
    setBusy(true);
    try {
      await onSave(trimmed);
      setName("");
    } catch {
      // The library view shows the error.
    } finally {
      setBusy(false);
    }
  }

  return (
    <Menu
      open={open}
      onClose={() => setOpen(false)}
      label="Saved"
      pressed={open}
      onToggle={() => setOpen((value) => !value)}
    >
      <div className="menu-list">
        {filters.length === 0 ? (
          <p className="menu-empty">No saved filters.</p>
        ) : (
          filters.map((filter) => (
            <div key={filter.id} className="menu-saved">
              <button type="button" className="menu-row" onClick={() => onApply(filter)}>
                <span>{filter.name}</span>
              </button>
              <button
                type="button"
                className="menu-x"
                aria-label={`Delete ${filter.name}`}
                disabled={busy}
                onClick={() => {
                  setBusy(true);
                  void onDelete(filter.id).finally(() => setBusy(false));
                }}
              >
                ×
              </button>
            </div>
          ))
        )}
      </div>
      {filtersActive ? (
        <form
          className="menu-save"
          onSubmit={(event) => {
            event.preventDefault();
            void save();
          }}
        >
          <input
            value={name}
            placeholder="Filter name"
            aria-label="Filter name"
            onChange={(event) => setName(event.target.value)}
          />
          <button type="submit" className="primary" disabled={busy || name.trim().length === 0}>
            Save
          </button>
        </form>
      ) : null}
    </Menu>
  );
}

export function isSortKey(value: string): value is SortKey {
  return (
    value === "added" ||
    value === "name" ||
    value === "updated" ||
    value === "visits" ||
    value === "favorites" ||
    value === "created" ||
    value === "visited" ||
    value === "myvisits" ||
    value === "timespent" ||
    value === "photos"
  );
}
