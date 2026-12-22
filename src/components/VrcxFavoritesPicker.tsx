import { useEffect, useId, useRef, useState } from "react";

import { vrcxWorldFavorites } from "../api";
import type { VrcxWorldFavorites } from "../types";

export function VrcxFavoritesPicker({ disabled, onAdd }: {
  disabled: boolean;
  onAdd: (ids: string[]) => void;
}) {
  const [source, setSource] = useState<VrcxWorldFavorites | null>(null);
  const [busy, setBusy] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState(false);
  const [selected, setSelected] = useState<string[]>([]);
  const trigger = useRef<HTMLButtonElement>(null);
  const panelId = useId();

  useEffect(() => {
    let active = true;
    void vrcxWorldFavorites(false).then(
      (result) => { if (active) setSource(result); },
      (reason: unknown) => { if (active) setError(String(reason)); },
    ).finally(() => { if (active) setBusy(false); });
    return () => { active = false; };
  }, []);

  useEffect(() => {
    if (disabled) {
      setOpen(false);
      setSelected([]);
    }
  }, [disabled]);

  async function browse() {
    setBusy(true);
    setError(null);
    try {
      const result = await vrcxWorldFavorites(true);
      if (result) {
        setSource(result);
        setSelected([]);
        setOpen(false);
      }
    } catch (reason) {
      setError(String(reason));
    } finally {
      setBusy(false);
    }
  }

  const categories = source?.categories ?? [];
  const checked = new Set(selected);
  const ids = [...new Set(categories.flatMap((category) => checked.has(category.name) ? category.worldIds : []))];
  const all = categories.length > 0 && selected.length === categories.length;
  function close() {
    setOpen(false);
    trigger.current?.focus();
  }

  return (
    <div className="vrcx-favorites"
      onBlur={(event) => {
        if (event.relatedTarget && !event.currentTarget.contains(event.relatedTarget)) setOpen(false);
      }}
      onKeyDown={(event) => {
        if (event.key === "Escape" && open && !disabled) {
          event.stopPropagation();
          close();
        }
      }}>
      <div className="vrcx-favorites-actions">
        {categories.length > 0 && (
          <button type="button" ref={trigger} aria-expanded={open && !disabled} aria-controls={panelId}
            title={source?.path} disabled={disabled || busy} onClick={() => setOpen(!open)}>
            VRCX Local Favorites ▾
          </button>
        )}
        <button type="button" title={source?.path} disabled={disabled || busy} onClick={() => void browse()}>
          {source ? "Browse…" : "Choose VRCX database…"}
        </button>
        {busy && <span className="hint" role="status">Checking VRCX…</span>}
        {!busy && source && !categories.length && <span className="hint" role="status">No local world favorites found.</span>}
      </div>
      {error && <p className="hint" role="alert">{error}</p>}
      {categories.length > 0 && (
        <div className="vrcx-favorites-panel" id={panelId} hidden={!open || disabled}>
          <label><input type="checkbox" checked={all} disabled={busy}
            onChange={() => setSelected(all ? [] : categories.map((category) => category.name))} /> Select all</label>
          <div className="vrcx-favorites-list" role="group" aria-label="VRCX favorite categories">
            {categories.map(({ name, worldIds }) => (
              <label key={name}>
                <input type="checkbox" checked={checked.has(name)} disabled={busy} onChange={() => {
                  setSelected((current) => current.includes(name) ? current.filter((item) => item !== name) : [...current, name]);
                }} />
                <span>{name}</span><span className="hint">{worldIds.length}</span>
              </label>
            ))}
          </div>
          <div className="vrcx-favorites-actions">
            <span className="hint" role="status">{ids.length} unique {ids.length === 1 ? "world" : "worlds"}</span>
            <button type="button" disabled={!ids.length || busy} onClick={() => {
              onAdd(ids);
              setSelected([]);
              close();
            }}>Add to list</button>
          </div>
        </div>
      )}
    </div>
  );
}
