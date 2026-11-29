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
export function VrcxPanel({ onImported }: { onImported: () => void }) {
  const [status, setStatus] = useState<VrcxStatus | null>(null);
  const [preview, setPreview] = useState<VrcxPreview | null>(null);
  const [report, setReport] = useState<VrcxReport | null>(null);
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
      setError(messageOf(reason));
    }
  }

  async function inspect(candidate?: string) {
    setBusy(true);
    setError(null);
    setReport(null);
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

  async function run() {
    setBusy(true);
    setError(null);
    try {
      const result = await vrcxImport(path ?? undefined);
      setReport(result);
      setPreview(null);
      await refresh();
      onImported();
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setBusy(false);
    }
  }

  async function undo() {
    setBusy(true);
    setError(null);
    try {
      await vrcxClear();
      setReport(null);
      await refresh();
      onImported();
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
            "No VRCX database found. Drop VRCX.sqlite3 on this window, or copy it here and try again."
          )}
          {status.importedVisits > 0 ? ` ${formatCount(status.importedVisits)} visits imported so far.` : ""}
        </p>
      ) : null}

      <div className="action-row">
        <button type="button" className="secondary" disabled={busy} onClick={() => void inspect()}>
          {busy ? "Reading…" : "Check what would import"}
        </button>
        {status && status.importedVisits > 0 ? (
          <button type="button" className="secondary" disabled={busy} onClick={() => void undo()}>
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
              onClick={() => void run()}
            >
              Import
            </button>
            <button type="button" className="secondary" disabled={busy} onClick={() => setPreview(null)}>
              Cancel
            </button>
          </div>
        </div>
      ) : null}

      {report ? (
        <p className="notice">
          Imported {formatCount(report.inserted)} visits
          {report.backfilled > 0 ? `, added a length to ${formatCount(report.backfilled)}` : ""}
          {report.skipped > 0 ? `, skipped ${formatCount(report.skipped)} duplicates` : ""}.{" "}
          {formatDuration(report.totalMs)} in total.
        </p>
      ) : null}
    </>
  );
}

function messageOf(reason: unknown): string {
  if (typeof reason === "string") {
    return reason;
  }
  if (reason instanceof Error && reason.message) {
    return reason.message;
  }
  return "The import failed.";
}
