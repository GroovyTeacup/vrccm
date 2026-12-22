import { convertFileSrc } from "@tauri-apps/api/core";
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type DragEvent, type RefObject } from "react";

import { capabilities, dragFile, openFile, pictureStripMetadata, pictureUpload, revealFile, vrReceiptPreview, worldAdd, worldGet } from "../api";
import { TileLetter } from "./TileLetter";
import { holdBackfill, reportThumbError, requestThumbs, thumbSrc, useThumb } from "../thumbStore";
import type { Picture, PictureDetail, PicturePlayer, World } from "../types";
import { Thumb } from "./Thumb";

const PLAYER_FILTER_AT = 12;

type Props = {
  active: boolean;
  summary: Picture;
  pictures: Picture[];
  detail: PictureDetail | null;
  error: string | null;
  onSelect: (path: string) => void;
  onClose: () => void;
  onOpenWorld: (id: string, name?: string | null) => void;
  onWorldAdded: () => void;
  /** Re-read this picture after its file changed on disk. */
  onMetadataStripped: () => void;
  onFavorite: (path: string, favorited: boolean) => void;
  detailsPinned: boolean;
  onToggleDetails: () => void;
  /** The details panel, so history can capture and restore its scroll. */
  detailsRef?: RefObject<HTMLDivElement | null>;
};

export function PictureViewer({
  active,
  summary,
  pictures,
  detail,
  error,
  onSelect,
  onClose,
  onOpenWorld,
  onWorldAdded,
  onMetadataStripped,
  onFavorite,
  detailsPinned,
  onToggleDetails,
  detailsRef,
}: Props) {
  const stageRef = useRef<HTMLDivElement>(null);
  const columnRef = useRef<HTMLDivElement>(null);
  const [frameCount, setFrameCount] = useState(5);
  const [failed, setFailed] = useState(false);
  /** Whether the original has decoded; until then the cached tile stands in. */
  const [heroLoaded, setHeroLoaded] = useState(false);
  const [playerFilter, setPlayerFilter] = useState("");
  const [copyState, setCopyState] = useState<"idle" | "copying" | "copied" | "failed">("idle");
  const [stripState, setStripState] = useState<"idle" | "armed" | "working" | "done" | "failed">("idle");
  const [uploadState, setUploadState] = useState<"idle" | "working" | "done" | "failed">("idle");
  const [revealState, setRevealState] = useState<"idle" | "failed">("idle");
  const [vrState, setVrState] = useState<"idle" | "working" | "rendered" | "shown" | "failed">("idle");
  // Hidden until the build confirms it has the renderer. Without this the button
  // appears in every build and fails with "Couldn't render" when the `vr` feature
  // is off.
  const [vrReady, setVrReady] = useState(false);
  // A hidden viewer stays mounted, but should not stall background tiles.
  useEffect(() => active ? holdBackfill() : undefined, [active]);
  const heroThumb = useThumb(summary.path, summary.thumb);
  const extra = detail && detail.path === summary.path ? detail : null;
  const title = summary.worldName || summary.fileName || "Picture";
  const ratio = summary.width && summary.height ? summary.width / summary.height : 16 / 9;
  const aspect = summary.width && summary.height ? `${summary.width} / ${summary.height}` : "16 / 9";
  const players = extra?.players ?? [];
  const isPng = summary.path.toLowerCase().endsWith(".png");
  const needle = playerFilter.trim().toLowerCase();
  const shownPlayers = needle
    ? players.filter(
        (player) =>
          player.displayName.toLowerCase().includes(needle) || player.id.toLowerCase().includes(needle),
      )
    : players;
  useEffect(() => {
    if (active) stageRef.current?.focus({ preventScroll: true });
  }, [active]);

  useEffect(() => {
    let cancelled = false;
    capabilities().then(
      (result) => {
        if (!cancelled) {
          setVrReady(result.vr);
        }
      },
      () => {
        // A build without the command at all: keep the button hidden.
        if (!cancelled) {
          setVrReady(false);
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, []);

  useEffect(() => {
    setFailed(false);
    setHeroLoaded(false);
    setPlayerFilter("");
    setCopyState("idle");
    setVrState("idle");
    setStripState("idle");
    setUploadState("idle");
    setRevealState("idle");
  }, [summary.path]);

  const nearby = windowAround(pictures, summary.path, frameCount);

  // The nearby strip and the hero both show tiles; the grid only asked for what
  // was on screen, so pictures either side of the open one may need asking for.
  // Joined into a key because `nearby` is a fresh array on every render.
  const nearbyKey = nearby.map((picture) => picture.path).join("\n");
  useEffect(() => {
    // `false`: the viewer is not the viewport owner. Replacing the grid's queue
    // here would cancel every card the gallery had asked for and leave them as
    // colour blocks until the next scroll.
    if (active) requestThumbs([summary.path, ...nearbyKey.split("\n").filter(Boolean)], false);
  }, [active, summary.path, nearbyKey]);

  useLayoutEffect(() => {
    const node = columnRef.current;
    if (!node) {
      return;
    }
    const fit = () => {
      const width = node.clientWidth;
      if (width <= 0) {
        return;
      }
      const gap = 8;
      const frame = 128;
      let count = Math.floor((width + gap) / (frame + gap));
      if (count % 2 === 0) {
        count -= 1;
      }
      count = Math.min(15, Math.max(1, count));
      setFrameCount((current) => (current === count ? current : count));
    };
    fit();
    const observer = new ResizeObserver(fit);
    observer.observe(node);
    return () => observer.disconnect();
  }, []);

  async function copyImage() {
    setCopyState("copying");
    try {
      const response = await fetch(convertFileSrc(summary.path));
      if (!response.ok) {
        throw new Error("copy failed");
      }
      const blob = await response.blob();
      const type = blob.type || "image/png";
      await navigator.clipboard.write([new ClipboardItem({ [type]: blob })]);
      setCopyState("copied");
    } catch {
      setCopyState("failed");
    }
  }

  /**
   * Render this picture as the VR receipt panel and send it to SteamVR.
   *
   * The PNG is written regardless, so this also works with no headset attached —
   * which is the normal case for a Quest over Virtual Desktop. When no headset
   * takes the panel, open the PNG instead so the result is still visible.
   */
  async function previewReceipt() {
    setVrState("working");
    try {
      const result = await vrReceiptPreview(summary.path);
      if (result.overlay) {
        setVrState("shown");
      } else if (result.png) {
        // No headset took the panel, so the render was written to a file.
        setVrState("rendered");
        await openFile(result.png);
      } else {
        setVrState("rendered");
      }
    } catch (reason) {
      setVrState("failed");
      // Not surfaced in the UI, but recorded: the log is the place to find out
      // why, and this is the class of error that used to vanish entirely.
      console.error("VR receipt render failed", reason);
    }
  }

  /**
   * Hand the picture to the operating system as a real file drag.
   *
   * The webview cannot start a native drag on its own, so the gesture is taken
   * over here and the plugin drives it. `preventDefault` matters: without it the
   * webview also starts its own drag, and the two fight.
   */
  function startFileDrag(event: DragEvent<HTMLElement>) {
    event.preventDefault();
    dragFile(summary.path).catch((reason: unknown) => {
      console.error("drag failed", reason);
    });
  }

  async function revealInFolder() {    setRevealState("idle");
    try {
      await revealFile(summary.path);
    } catch (reason) {
      setRevealState("failed");
      console.error("reveal failed", reason);
    }
  }

  /**
   * Strip VRChat's metadata from the PNG, two presses.
   *
   * The file is rewritten in place, so it arms first rather than acting on one
   * click. `onMetadataStripped` lets the gallery re-read the picture, because
   * the world and author it was showing came from the chunks just removed.
   */
  async function stripMetadata() {
    if (stripState === "idle") {
      setStripState("armed");
      return;
    }
    if (stripState !== "armed") {
      return;
    }
    setStripState("working");
    try {
      await pictureStripMetadata(summary.path);
      setStripState("done");
      onMetadataStripped();
    } catch (reason) {
      setStripState("failed");
      console.error("strip metadata failed", reason);
    }
  }

  async function uploadToGallery() {
    if (uploadState === "working" || uploadState === "done") {
      return;
    }
    setUploadState("working");
    try {
      await pictureUpload(summary.path);
      setUploadState("done");
    } catch (reason) {
      setUploadState("failed");
      console.error("gallery upload failed", reason);
    }
  }

  return (
    <div
      className={detailsPinned ? "picture-stage pinned" : "picture-stage"}
      role="dialog"
      aria-modal="true"
      aria-label={title}
      tabIndex={-1}
      ref={stageRef}
    >
      <button type="button" className="picture-close" aria-label="Close" onClick={onClose}>
        <span aria-hidden="true">×</span>
      </button>
      <div className="picture-main">
      <div className="picture-column" ref={columnRef}>
        <div
          className="picture-stack"
          style={{ "--picture-ratio": ratio, "--picture-extra": "56px" } as CSSProperties}
        >
          <div className="picture-hero-wrap">
            {failed ? (
              <div className="picture-fallback picture-hero" style={{ aspectRatio: aspect }}>
                {(title || "?").slice(0, 1).toUpperCase()}
              </div>
            ) : (
              <>
                {/* The tile stands in while the original decodes: it is already
                    cached, so the stage is never blank. */}
                {heroThumb.thumb && !heroThumb.failed && !heroLoaded ? (
                  <img
                    className="picture-hero-standin"
                    alt=""
                    src={thumbSrc(heroThumb.thumb, heroThumb.version)}
                    decoding="async"
                    aria-hidden="true"
                    onError={(event) => {
                      if (heroThumb.thumb) {
                        reportThumbError(summary.path, event.currentTarget);
                      }
                    }}
                  />
                ) : null}
                <img
                  className="picture-hero"
                  alt=""
                  style={{ aspectRatio: aspect }}
                  src={convertFileSrc(summary.path)}
                  decoding="async"
                  draggable
                  onLoad={() => setHeroLoaded(true)}
                  onDragStart={startFileDrag}
                  onError={() => setFailed(true)}
                />
              </>
            )}
          </div>
          <PictureCaption summary={summary} extra={extra} title={title} />
        </div>
      </div>
      {nearby.length > 1 ? (
        <nav className="picture-nearby" aria-label="Nearby pictures" onClick={(event) => event.stopPropagation()}>
          {nearby.map((picture) => {
            const current = picture.path === summary.path;
            const label = picture.worldName || picture.fileName;
            return (
              <button
                key={picture.path}
                type="button"
                className={current ? "nearby-frame current" : "nearby-frame"}
                aria-current={current ? "true" : undefined}
                aria-label={label}
                title={label}
                onClick={() => onSelect(picture.path)}
              >
                <NearbyFrame picture={picture} />
              </button>
            );
          })}
        </nav>
      ) : null}
      </div>
      <div
        className={detailsPinned ? "picture-details pinned" : "picture-details"}
        onClick={(event) => event.stopPropagation()}
      >
        <button type="button" className="picture-edge" aria-label="Details" aria-controls="picture-detail-panel">
          <span className="picture-edge-label">Details</span>
          <span className="picture-edge-mark" />
        </button>
        <aside id="picture-detail-panel" className="drawer picture-drawer" ref={detailsRef}>
        <div className="picture-heading">
          <div className="picture-heading-copy">
            <h2>{title}</h2>
            {summary.authorName ? <p>{summary.authorName}</p> : null}
          </div>
          <button
            type="button"
            className={detailsPinned ? "secondary dock-button on" : "secondary dock-button"}
            aria-pressed={detailsPinned}
            onClick={onToggleDetails}
          >
            {detailsPinned ? "Unpin" : "Pin"}
          </button>
        </div>
        <div className="action-row">
          <button
            type="button"
            className={summary.favorited ? "primary" : "secondary"}
            aria-pressed={summary.favorited}
            onClick={() => onFavorite(summary.path, !summary.favorited)}
          >
            {summary.favorited ? "Favorited" : "Favorite"}
          </button>
        </div>
        {error ? <p className="banner" role="alert">{error}</p> : null}
        <dl className="facts">
          {summary.takenAt ? (
            <div>
              <dt>Taken</dt>
              <dd>{formatTaken(summary.takenAt)}</dd>
            </div>
          ) : null}
          {summary.width != null && summary.height != null ? (
            <div>
              <dt>Resolution</dt>
              <dd>
                {summary.width.toLocaleString()}×{summary.height.toLocaleString()}
              </dd>
            </div>
          ) : null}
          {extra ? (
            <div>
              <dt>Size</dt>
              <dd>{formatBytes(extra.fileSize)}</dd>
            </div>
          ) : null}
          <div>
            <dt>File</dt>
            <dd>{summary.fileName}</dd>
          </div>
          {extra?.instanceId ? (
            <div>
              <dt>Instance</dt>
              <dd className="mono">{extra.instanceId}</dd>
            </div>
          ) : null}
          {extra?.note ? (
            <div>
              <dt>Note</dt>
              <dd className="picture-note">{extra.note}</dd>
            </div>
          ) : null}
        </dl>
        {extra && players.length > 0 ? (
          <PlayerList
            players={players}
            shown={shownPlayers}
            filter={playerFilter}
            filtering={needle.length > 0}
            onFilter={setPlayerFilter}
          />
        ) : null}
        <button
          type="button"
          className="secondary wide picture-copy"
          disabled={copyState === "copying"}
          onClick={() => void copyImage()}
        >
          {copyLabel(copyState)}
        </button>
        <div className="picture-actions">
          <button
            type="button"
            className="secondary"
            title={revealState === "failed" ? "Could not open Explorer" : "Show this file in Explorer"}
            onClick={() => void revealInFolder()}
          >
            {revealState === "failed" ? "Couldn't open" : "Show in folder"}
          </button>
          <button
            type="button"
            className={stripState === "armed" ? "danger" : "secondary"}
            disabled={stripState === "working" || stripState === "done"}
            title="Remove the VRChat metadata chunks from this PNG"
            onClick={() => void stripMetadata()}
          >
            {stripLabel(stripState)}
          </button>
          {isPng ? (
            <button
              type="button"
              className="secondary"
              disabled={uploadState === "working" || uploadState === "done"}
              title="Upload this picture to your VRChat gallery"
              onClick={() => void uploadToGallery()}
            >
              {uploadLabel(uploadState)}
            </button>
          ) : null}
        </div>
        {vrReady ? (
          <button
            type="button"
            className="secondary wide picture-copy"
            disabled={vrState === "working"}
            title="Render this picture as the SteamVR receipt panel"
            onClick={() => void previewReceipt()}
          >
            {vrLabel(vrState)}
          </button>
        ) : null}
        {summary.worldId ? (
          <PictureWorld
            id={summary.worldId}
            name={summary.worldName}
            author={summary.authorName}
            onOpen={onOpenWorld}
            onAdded={onWorldAdded}
          />
        ) : null}
        </aside>
      </div>
    </div>
  );
}

function PictureWorld({
  id,
  name,
  author,
  onOpen,
  onAdded,
}: {
  id: string;
  name: string;
  author: string;
  onOpen: (id: string, name?: string | null) => void;
  onAdded: () => void;
}) {
  const [world, setWorld] = useState<World | null>(null);
  const [missing, setMissing] = useState(false);
  const [adding, setAdding] = useState(false);
  const [addError, setAddError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    setWorld(null);
    setMissing(false);
    setAdding(false);
    setAddError(null);
    worldGet(id).then(
      (next) => {
        if (!cancelled) {
          setWorld(next);
        }
      },
      () => {
        if (!cancelled) {
          setMissing(true);
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [id]);

  async function add() {
    if (adding) {
      return;
    }
    setAdding(true);
    setAddError(null);
    try {
      const outcome = await worldAdd(id);
      setWorld(outcome.world);
      setMissing(false);
      onAdded();
      if (!outcome.ok && outcome.message) {
        setAddError(outcome.message);
      }
    } catch (reason) {
      setAddError(messageOf(reason));
    } finally {
      setAdding(false);
    }
  }

  const title = world?.name || name || id;
  const by = world?.authorName || author;
  const body = (
    <>
      {world ? (
        <Thumb world={world} />
      ) : (
        <span className="thumb placeholder">{(title || "?").slice(0, 1).toUpperCase()}</span>
      )}
      <span className="picture-world-copy">
        <span className="picture-meta-name">{title}</span>
        <span className="picture-meta-sub">{missing ? "Not in the library" : by}</span>
        {addError ? <span className="picture-world-error">{addError}</span> : null}
      </span>
    </>
  );
  if (!world) {
    return (
      <div className="picture-world-card">
        {body}
        {missing ? (
          <button
            type="button"
            className="secondary picture-world-add"
            disabled={adding}
            aria-label="Add to library"
            onClick={() => void add()}
          >
            {adding ? "Adding…" : "Add"}
          </button>
        ) : null}
      </div>
    );
  }
  return (
    <button
      type="button"
      className="picture-world-card"
      onClick={() => onOpen(world.id, world.name || title || null)}
    >
      {body}
    </button>
  );
}

function windowAround(pictures: Picture[], path: string, count: number): Picture[] {
  if (count < 2) {
    return [];
  }
  const index = pictures.findIndex((picture) => picture.path === path);
  if (index < 0) {
    return [];
  }
  const size = Math.min(count, pictures.length);
  const start = Math.max(0, Math.min(index - Math.floor(size / 2), pictures.length - size));
  return pictures.slice(start, start + size);
}

function PictureCaption({
  summary,
  extra,
  title,
}: {
  summary: Picture;
  extra: PictureDetail | null;
  title: string;
}) {
  const resolution =
    summary.width != null && summary.height != null
      ? `${summary.width.toLocaleString()}×${summary.height.toLocaleString()}`
      : null;
  const size = extra ? formatBytes(extra.fileSize) : null;
  if (!title && !summary.authorName && !resolution && !size) {
    return null;
  }
  return (
    <div className="picture-meta">
      <div className="picture-meta-side">
        <span className="picture-meta-name">{title}</span>
        {summary.authorName ? <span className="picture-meta-sub">{summary.authorName}</span> : null}
      </div>
      {resolution || size ? (
        <div className="picture-meta-side end">
          {resolution ? <span className="picture-meta-name">{resolution}</span> : null}
          {size ? <span className="picture-meta-sub">{size}</span> : null}
        </div>
      ) : null}
    </div>
  );
}

function NearbyFrame({ picture }: { picture: Picture }) {
  const { thumb, failed, version } = useThumb(picture.path, picture.thumb);
  const letter = (picture.worldName || picture.fileName || "?").slice(0, 1).toUpperCase();
  // The strip is only a few frames wide; a tile is plenty and keeps the viewer
  // from decoding a dozen originals.
  if (failed || !thumb) {
    return <TileLetter letter={letter} failed={failed} className="nearby-fallback" />;
  }
  return (
    <img
      alt=""
      src={thumbSrc(thumb, version)}
      decoding="async"
      draggable={false}
      onError={(event) => {
        reportThumbError(picture.path, event.currentTarget);
      }}
    />
  );
}

function PlayerList({
  players,
  shown,
  filter,
  filtering,
  onFilter,
}: {
  players: PicturePlayer[];
  shown: PicturePlayer[];
  filter: string;
  filtering: boolean;
  onFilter: (value: string) => void;
}) {
  const count = filtering ? `${shown.length} of ${players.length}` : String(players.length);
  return (
    <section className="picture-players">
      <h3>
        Players <span className="muted">{count}</span>
      </h3>
      {players.length > PLAYER_FILTER_AT ? (
        <input
          value={filter}
          placeholder="Filter players"
          aria-label="Filter players"
          onChange={(event) => onFilter(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === "Escape" && filter) {
              event.preventDefault();
              event.stopPropagation();
              onFilter("");
            }
          }}
        />
      ) : null}
      {shown.length === 0 ? (
        <p className="muted">No players match.</p>
      ) : (
        <div className="player-pills">
          {shown.map((player, index) => (
            <span className="player-pill" key={`${player.id}:${player.displayName}:${index}`}>
              {player.displayName || player.id}
            </span>
          ))}
        </div>
      )}
    </section>
  );
}

function copyLabel(state: "idle" | "copying" | "copied" | "failed"): string {
  if (state === "copying") {
    return "Copying…";
  }
  if (state === "copied") {
    return "Copied";
  }
  if (state === "failed") {
    return "Couldn't copy";
  }
  return "Copy image";
}

function stripLabel(state: "idle" | "armed" | "working" | "done" | "failed"): string {
  if (state === "armed") {
    return "Delete metadata?";
  }
  if (state === "working") {
    return "Deleting…";
  }
  if (state === "done") {
    return "Metadata removed";
  }
  if (state === "failed") {
    return "Couldn't delete";
  }
  return "Delete metadata";
}

function uploadLabel(state: "idle" | "working" | "done" | "failed"): string {
  if (state === "working") {
    return "Uploading…";
  }
  if (state === "done") {
    return "Uploaded";
  }
  if (state === "failed") {
    return "Couldn't upload";
  }
  return "Upload";
}

function vrLabel(state: "idle" | "working" | "rendered" | "shown" | "failed"): string {
  if (state === "working") {
    return "Rendering…";
  }
  if (state === "shown") {
    return "Showing in headset";
  }
  if (state === "rendered") {
    return "Rendered (no headset)";
  }
  if (state === "failed") {
    return "Couldn't render";
  }
  return "Send to VR";
}

function formatTaken(value: string): string {
  const [date, time] = value.split("T");
  if (!time) {
    return date;
  }
  return `${date} ${time.slice(0, 8)}`;
}

function formatBytes(size: number): string {
  if (size < 1024) {
    return `${size} B`;
  }
  const units = ["KB", "MB", "GB"];
  let value = size / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const digits = value >= 100 ? 0 : value >= 10 ? 1 : 2;
  return `${value.toFixed(digits)} ${units[unit]}`;
}

function messageOf(reason: unknown): string {
  if (typeof reason === "string") {
    return reason;
  }
  if (reason instanceof Error) {
    return reason.message;
  }
  return "Couldn't add that world.";
}
