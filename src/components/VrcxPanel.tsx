import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";

import { vrcxClear, vrcxImport, vrcxPreview, vrcxStatus } from "../api";
import { formatCount, formatDuration, formatWhen } from "../format";
import type { VrcxPreview, VrcxReport, VrcxStatus } from "../types";

/**
 * Bring VRCX's visit history into this app.
 *
 * VRCX has been recording where you went for years, with how long you stayed;
 * this app only knows what it has watched itself. The import is additive and
 * idempotent — running it twice changes nothing the second time — so the panel
 * is built around showing the numbers first and letting the user decide.
 *
 * A dropped file is offered rather than used: silently importing whatever
 * happens to land on the window would be surprising, and the preview is cheap.
 */
export function VrcxPanel({ onVisitsChanged }: { onVisitsChanged?: () => void }) {
  const [status, setStatus] = useState<VrcxStatus | null>(null);
  const [preview, setPreview] = useState<VrcxPreview | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [path, setPath] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    void refresh();
  }, []);

  // Tauri delivers a file drop as a window event. Only a SQLite file is worth
  // reacting to, so a screenshot dropped by accident does not blank the panel.
  useEffect(() => {
    let cancelled = false;
    let unlisten: (() => void) | undefined;
    void listen<{ paths: string[] }>("tauri://drag-drop", (event) => {
      const dropped = event.payload.paths.find((item) => /\.sqlite3?$/i.test(item));
      if (dropped) {
        void inspect(dropped);
      }
    }).then((stop) => {
      if (cancelled) {
        stop();
      } else {
        unlisten = stop;
      }
    });
    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, []);

  async function refresh() {
    try {
      setStatus(await vrcxStatus());
    } catch (reason) {
      setStatus(null);
      setError(messageOf(reason));
    }
  }

  async function inspect(candidate?: string) {
    setBusy(true);
    setError(null);
    setNotice(null);
    setPreview(null);
    try {
      const next = await vrcxPreview(candidate);
      setPreview(next);
      setPath(next.path);
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setBusy(false);
    }
  }

  async function updateVisits(action: "import" | "clear") {
    setBusy(true);
    setError(null);
    setNotice(null);
    try {
      if (action === "import") {
        const report = await vrcxImport(path ?? undefined);
        setNotice(importSummary(report));
      } else {
        const removed = await vrcxClear();
        setNotice(`Removed ${formatCount(removed)} imported ${removed === 1 ? "visit" : "visits"}.`);
      }
      setPreview(null);
      onVisitsChanged?.();
      await refresh();
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setBusy(false);
    }
  }

  const detected = status?.found === true;

  return (
    <>
      <h2>Visit history from VRCX</h2>
      <p className="hint">
        VRCX has recorded every world you entered and how long you stayed. Importing it keeps that history — and
        fills in the length of visits this app already saw but could not time. Nothing is overwritten, and importing
        twice changes nothing. VRCX&apos;s database is only ever read.
      </p>

      {status ? (
        <p className="muted">
          {detected ? (
            <>
              Found <span className="mono">{status.path}</span>
            </>
          ) : (
            "No VRCX database found. Drop VRCX.sqlite3 or a VRCX backup (.sqlite or .sqlite3) on this window."
          )}
          {status.importedVisits > 0 ? ` ${formatCount(status.importedVisits)} visits imported so far.` : ""}
        </p>
      ) : null}

      <div className="action-row">
        <button type="button" className="secondary" disabled={busy} onClick={() => void inspect()}>
          {busy ? "Reading…" : "Check what would import"}
        </button>
        {status && status.importedVisits > 0 ? (
          <button type="button" className="secondary" disabled={busy} onClick={() => void updateVisits("clear")}>
            Remove imported visits
          </button>
        ) : null}
      </div>

      {error ? <p className="banner">{error}</p> : null}

      {preview ? (
        <div className="notice">
          <p>
            {formatCount(preview.worlds)} worlds, {formatCount(preview.rowsUsable)} visits
            {preview.firstAt && preview.lastAt
              ? ` from ${formatWhen(preview.firstAt)} to ${formatWhen(preview.lastAt)}`
              : ""}
            . {formatDuration(preview.totalMs)} recorded in total.
          </p>
          <p>
            {preview.newVisits > 0 ? `${formatCount(preview.newVisits)} new visits. ` : ""}
            {preview.backfilled > 0 ? `${formatCount(preview.backfilled)} visits gain a length. ` : ""}
            {preview.newVisits === 0 && preview.backfilled === 0
              ? "Everything here is already imported."
              : ""}
          </p>
          {preview.rowsTotal > preview.rowsUsable ? (
            <p className="muted">
              {formatCount(preview.rowsTotal - preview.rowsUsable)} rows skipped — no world id, or an instance
              placeholder.
            </p>
          ) : null}
          <div className="action-row">
            <button
              type="button"
              className="primary"
              disabled={busy || (preview.newVisits === 0 && preview.backfilled === 0)}
              onClick={() => void updateVisits("import")}
            >
              Import
            </button>
            <button type="button" className="secondary" disabled={busy} onClick={() => setPreview(null)}>
              Cancel
            </button>
          </div>
        </div>
      ) : null}

      {notice ? <p className="notice" role="status">{notice}</p> : null}
    </>
  );
}

function importSummary({ inserted, backfilled, skipped, totalMs }: VrcxReport): string {
  const parts = [];
  if (inserted) parts.push(`Imported ${formatCount(inserted)} ${inserted === 1 ? "visit" : "visits"}.`);
  if (backfilled) parts.push(`Added ${formatCount(backfilled)} missing ${backfilled === 1 ? "duration" : "durations"}.`);
  if (!inserted && !backfilled) parts.push("No new visits or durations to import.");
  if (skipped) parts.push(`Skipped ${formatCount(skipped)} ${skipped === 1 ? "duplicate" : "duplicates"}.`);
  if (totalMs > 0) parts.push(`${formatDuration(totalMs)} recorded in VRCX.`);
  return parts.join(" ");
}

function messageOf(reason: unknown): string {
  if (typeof reason === "string") {
    return reason;
  }
  if (reason instanceof Error && reason.message) {
    return reason.message;
  }
  return "The VRCX operation failed.";
}
