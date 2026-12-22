import { listen } from "@tauri-apps/api/event";
import { useEffect, useRef, useState } from "react";

import { worldsImport, worldsImportCancel } from "../api";
import { TagField } from "./TagField";
import { VrcxFavoritesPicker } from "./VrcxFavoritesPicker";
import type { ImportProgress, ImportReport } from "../types";

type Props = {
  onClose: () => void;
  onPrepare: () => Promise<void>;
  onWorldsChanged?: () => void;
};

type LogLine = {
  index: number;
  id: string;
  name: string;
  code: ImportProgress["code"];
  message: string;
};

// For a VRCX export, only the ID cell identifies a world; a name can contain a world ID too.
function csvFields(line: string): string[] {
  return Array.from(`,${line}`.matchAll(/,(?:"((?:[^"]|"")*)"[^\S\r\n]*(?=,|$)|([^,]*))/g),
    ([, quoted, plain]) => quoted === undefined ? plain.trim() : quoted.replaceAll('""', '"'));
}

function appendWorldIds(text: string, ids: string[]): string {
  const lines = text.split(/\r?\n/).map((line) => line.trim());
  const columns = ["ID", "Name", "Author ID", "Author Name", "Thumbnail"];
  const header = lines.findIndex((line) => {
    const fields = csvFields(line);
    return fields.includes("ID") && fields.every((field) => columns.includes(field));
  });
  const idColumn = header < 0 ? -1 : csvFields(lines[header]).indexOf("ID");
  const existing = new Set(lines.flatMap((line, index) => {
    if (!line || index === header) return [];
    const fields = idColumn < 0 ? [line] : csvFields(line);
    const cell = fields[fields.length === 1 ? 0 : idColumn] ?? "";
    const start = cell.indexOf("wrld_");
    return start < 0 ? [] : [cell.slice(start, start + 41).toLowerCase()];
  }));
  const additions = [...new Set(ids)].filter((id) => !existing.has(id));
  if (!additions.length) return text;
  const newline = text.includes("\r\n") ? "\r\n" : "\n";
  return text + (text && !text.endsWith("\n") ? newline : "") + additions.join(newline);
}

export function ImportDialog({ onClose, onPrepare, onWorldsChanged }: Props) {
  const [text, setText] = useState("");
  const [tags, setTags] = useState<string[]>([]);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [progress, setProgress] = useState<ImportProgress | null>(null);
  const [lines, setLines] = useState<LogLine[]>([]);
  const [report, setReport] = useState<ImportReport | null>(null);
  const boxRef = useRef<HTMLTextAreaElement>(null);
  const logRef = useRef<HTMLUListElement>(null);
  const stickRef = useRef(true);

  useEffect(() => {
    if (!report) boxRef.current?.focus();
  }, [report]);

  useEffect(() => {
    function onKey(event: KeyboardEvent) {
      if (event.key !== "Escape") {
        return;
      }
      if (running) {
        void worldsImportCancel();
        return;
      }
      onClose();
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose, running]);

  function resetResult() {
    setError(null);
    setReport(null);
    setProgress(null);
    setLines([]);
    stickRef.current = true;
  }

  function startNewImport() {
    setText("");
    setTags([]);
    resetResult();
  }

  async function run() {
    if (!text.trim() || running || report) {
      return;
    }
    setRunning(true);
    resetResult();
    let unlisten: (() => void) | undefined;
    try {
      unlisten = await listen<ImportProgress>("worlds-import", (event) => {
        setProgress(event.payload);
        setLines((current) => applyProgress(current, event.payload));
      });
      await onPrepare();
      const result = await worldsImport(text, tags);
      setReport(result);
      // Neither cancellation nor a later tag failure rolls back saved worlds.
      if (result.added > 0 || result.updated > 0 || result.failed.some((item) => item.saved)) {
        onWorldsChanged?.();
      }
    } catch (reason) {
      setError(messageOf(reason));
    } finally {
      setRunning(false);
      unlisten?.();
    }
  }

  const added = report?.added ?? progress?.added ?? 0;
  const updated = report?.updated ?? progress?.updated ?? 0;
  const failedCount = report?.failed.length ?? lines.filter((line) => line.code === "failed").length;

  useEffect(() => {
    const log = logRef.current;
    if (stickRef.current && log) {
      log.scrollTop = log.scrollHeight;
    }
  }, [lines]);

  return (
    <div
      className="modal-backdrop"
      onMouseDown={(event) => {
        if (!running && event.target === event.currentTarget) {
          onClose();
        }
      }}
    >
      <form
        className="modal"
        role="dialog"
        aria-modal="true"
        aria-labelledby="import-title"
        onSubmit={(event) => {
          event.preventDefault();
          void run();
        }}
      >
        <h2 id="import-title">Import worlds</h2>
        <p className="hint">
          Paste one world id or vrchat.com link per line, or a VRCX world export. Uses the auth cookie on the settings
          page. Worlds already saved are reused. New worlds are fetched one at a time. If VRChat asks for a pause,
          that request waits and tries again.
        </p>
        <VrcxFavoritesPicker disabled={running || report !== null} onAdd={(ids) => setText((current) => appendWorldIds(current, ids))} />
        <label>
          Worlds
          <textarea
            ref={boxRef}
            value={text}
            spellCheck={false}
            rows={12}
            disabled={running}
            readOnly={report !== null}
            className={lines.length > 0 ? "collapsed" : undefined}
            placeholder={"wrld_...\nhttps://vrchat.com/home/world/wrld_..."}
            onChange={(event) => setText(event.target.value)}
          />
        </label>
        <div className="tag-editor">
          <h3>Tags for imported worlds</h3>
          <TagField key={report ? "complete" : "editing"} tags={tags} busy={running || report !== null} onChange={setTags} />
          <p className="hint">
            Added on top of any auto-mapped tags. Worlds already in the library keep the tags they have.
          </p>
        </div>
        {error ? <p className="banner">{error}</p> : null}
        {progress || report ? (
          <p className="notice">
            {report ? (
              <>
                Added {added}. Updated {updated}.
                {failedCount > 0 ? ` ${failedCount} failed.` : ""}
                {report.duplicates > 0 ? ` ${report.duplicates} repeated ids skipped.` : ""}
                {report.cancelled ? " Stopped early." : ""}
              </>
            ) : (
              <>
                {progress && progress.index > 0 ? `${progress.index} of ${progress.total}. ` : ""}
                Added {added}. Updated {updated}.
                {failedCount > 0 ? ` ${failedCount} failed.` : ""}
              </>
            )}
          </p>
        ) : null}
        {lines.length > 0 ? (
          <ul
            className="import-log"
            ref={logRef}
            aria-label="Import progress"
            onScroll={(event) => {
              const log = event.currentTarget;
              stickRef.current = log.scrollHeight - log.scrollTop - log.clientHeight < 32;
            }}
          >
            {lines.map((line, index) => (
              <li key={`${line.index}-${line.id}-${index}`} className={line.code} title={line.name ? line.id : undefined}>
                <span className="import-index">{line.index > 0 ? line.index : ""}</span>
                <span className={`import-status ${line.code}`}>{statusLabel(line.code)}</span>
                <span className="import-line-text">{lineText(line)}</span>
              </li>
            ))}
          </ul>
        ) : null}
        <div className="action-row">
          {report ? (
            <>
              <button type="button" className="primary" onClick={startNewImport}>
                New import
              </button>
              <button type="button" className="secondary" onClick={onClose}>
                Close
              </button>
            </>
          ) : (
            <>
              <button type="submit" className="primary" disabled={running || text.trim().length === 0}>
                {running ? "Importing…" : "Import"}
              </button>
              <button
                type="button"
                className="secondary"
                onClick={() => {
                  if (running) {
                    void worldsImportCancel();
                    return;
                  }
                  onClose();
                }}
              >
                {running ? "Stop" : "Cancel"}
              </button>
            </>
          )}
        </div>
      </form>
    </div>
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

function applyProgress(lines: LogLine[], event: ImportProgress): LogLine[] {
  const next: LogLine = {
    index: event.index,
    id: event.id,
    name: event.name,
    code: event.code,
    message: event.message,
  };
  if (event.code !== "working") {
    const working = lines.findIndex((line) => line.code === "working" && line.id === event.id);
    if (working !== -1) {
      const copy = lines.slice();
      copy[working] = next;
      return copy;
    }
  }
  return [...lines, next];
}

function statusLabel(code: LogLine["code"]): string {
  switch (code) {
    case "working":
      return "Fetching";
    case "added":
      return "Added";
    case "updated":
      return "Updated";
    case "cached":
      return "Reused";
    default:
      return "Failed";
  }
}

function lineText(line: LogLine): string {
  const title = line.name || line.id;
  if (line.code === "failed" && line.message) {
    return `${title} — ${line.message}`;
  }
  return title;
}
