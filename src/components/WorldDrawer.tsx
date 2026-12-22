import { useEffect, useState, type RefObject } from "react";

import { openExternal, picturesForWorld, worldVisits } from "../api";
import { TileLetter } from "./TileLetter";
import { reportThumbError, requestThumbs, seedThumbs, thumbSrc, useThumb } from "../thumbStore";
import {
  formatCount,
  formatDuration,
  formatWhen,
  instanceLaunchUrl,
  platformLabel,
  releaseStatusLabel,
  visitText,
  youtubeUrl,
} from "../format";
import { useOwnUserId, useInstanceType } from "../useOwnUserId";
import { LaunchButton } from "./LaunchButton";
import type { Picture, VisitStats, World, WorldPictures } from "../types";
import { Thumb } from "./Thumb";
import { TagField } from "./TagField";
import { TagName } from "./TagName";

const WORLD_PICTURE_LIMIT = 16;

type Props = {
  world: World | null;
  busy: boolean;
  onFavorite: (id: string, favorited: boolean) => void;
  onRefresh: (id: string) => void;
  onDelete: (id: string) => void;
  onTags: (id: string, tags: string[]) => void;
  onNote: (id: string, note: string) => void;
  onFilterTag: (tag: string, extend: boolean) => void;
  onFilterAuthor: () => void;
  onOpenPicture?: (path: string) => void;
  onOpenWorldGallery?: (worldId: string, worldName?: string | null) => void;
  closing?: boolean;
  onExited?: () => void;
  /** Docked as a layout column instead of an overlay; session-only. */
  pinned?: boolean;
  onTogglePinned?: () => void;
  /** Opened from VRChat search. The world is not in the library yet. */
  preview?: boolean;
  onAdd?: () => void;
  /** The panel element, so history can capture and restore its scroll. */
  drawerRef?: RefObject<HTMLElement | null>;
};

export function WorldDrawer({
  world,
  busy,
  onFavorite,
  onRefresh,
  onDelete,
  onTags,
  onNote,
  onFilterTag,
  onFilterAuthor,
  onOpenPicture,
  onOpenWorldGallery,
  closing = false,
  onExited,
  pinned = false,
  onTogglePinned,
  preview = false,
  onAdd,
  drawerRef,
}: Props) {
  const [copied, setCopied] = useState(false);
  const [confirmRemove, setConfirmRemove] = useState(false);
  const [worldPictures, setWorldPictures] = useState<WorldPictures>({ total: 0, pictures: [] });
  const [visits, setVisits] = useState<VisitStats | null>(null);
  const ownUserId = useOwnUserId();
  const [instanceType, setInstanceType] = useInstanceType();

  useEffect(() => {
    setCopied(false);
    setConfirmRemove(false);
  }, [world?.id]);

  useEffect(() => {
    if (!world) {
      setWorldPictures({ total: 0, pictures: [] });
      return;
    }
    const id = world.id;
    let cancelled = false;
    picturesForWorld(id, WORLD_PICTURE_LIMIT)
      .then((result) => {
        if (!cancelled) {
          setWorldPictures(result);
          // Cached tiles ride along with the rows, so the strip paints at once.
          seedThumbs(result.pictures);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setWorldPictures({ total: 0, pictures: [] });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [world?.id]);

  // Time spent is a separate query because it is a different table's business:
  // the world row only knows how many times, not how long.
  useEffect(() => {
    if (!world) {
      setVisits(null);
      return;
    }
    const id = world.id;
    let cancelled = false;
    worldVisits(id)
      .then((result) => {
        if (!cancelled) {
          setVisits(result);
        }
      })
      .catch(() => {
        if (!cancelled) {
          setVisits(null);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [world?.id]);

  if (!world) {
    return (
      <aside className="drawer empty-drawer">
        <p>Select a world to see its details.</p>
      </aside>
    );
  }

  const video = youtubeUrl(world.previewYoutubeId);
  const title = world.name || world.id;

  async function copyId() {
    try {
      await navigator.clipboard.writeText(world!.id);
      setCopied(true);
    } catch {
      setCopied(false);
    }
  }

  return (
    <aside
      ref={drawerRef}
      className={`drawer${pinned ? " pinned" : ""}${closing ? " closing" : ""}`}
      onAnimationEnd={(event) => {
        if (event.target !== event.currentTarget || event.animationName !== "drawer-out") {
          return;
        }
        onExited?.();
      }}
    >
      <div className="drawer-hero">
        <Thumb world={world} large />
        <div className="drawer-heading">
          <h2>{title}</h2>
          {onTogglePinned ? (
            <button
              type="button"
              className={pinned ? "secondary dock-button on" : "secondary dock-button"}
              aria-pressed={pinned}
              onClick={onTogglePinned}
            >
              {pinned ? "Unpin" : "Pin"}
            </button>
          ) : null}
        </div>
        {world.authorName || world.authorId ? (
          <button type="button" className="muted author-link" onClick={onFilterAuthor}>
            {world.authorName || world.authorId}
          </button>
        ) : (
          <p className="muted">Unknown author</p>
        )}
      </div>

      <div className="action-row">
        {preview ? (
          <button type="button" className="primary" disabled={busy} onClick={onAdd}>
            {busy ? "Adding…" : "Add"}
          </button>
        ) : (
          <button
            type="button"
            className={world.favorited ? "primary" : "secondary"}
            aria-pressed={world.favorited}
            disabled={busy}
            onClick={() => onFavorite(world.id, !world.favorited)}
          >
            {world.favorited ? "Favorited" : "Favorite"}
          </button>
        )}
        <button type="button" className="secondary" onClick={() => void copyId()}>
          {copied ? "Copied" : "Copy ID"}
        </button>
        {preview ? null : (
          <button type="button" className="secondary" disabled={busy} onClick={() => onRefresh(world.id)}>
            Refresh
          </button>
        )}
        <LaunchButton
          type={instanceType}
          onChange={setInstanceType}
          disabled={!world}
          onLaunch={() => {
            if (world) {
              void openExternal(instanceLaunchUrl(world.id, ownUserId, instanceType));
            }
          }}
        />
      </div>

      {world.fetchError ? <p className="banner">{world.fetchError}</p> : null}

      {worldPictures.pictures.length > 0 ? (
        <WorldPicturesStrip
          pictures={worldPictures.pictures}
          total={worldPictures.total}
          onOpenPicture={onOpenPicture}
          onOpenWorldGallery={
            onOpenWorldGallery
              ? () => onOpenWorldGallery(world.id, world.name || null)
              : undefined
          }
        />
      ) : null}

      {preview ? null : (
        <section className="tag-editor">
          <h3>Tags</h3>
          <TagField
            key={world.id}
            tags={world.userTags}
            busy={busy}
            onChange={(next) => onTags(world.id, next)}
            onActivate={onFilterTag}
          />
        </section>
      )}

      {preview ? null : (
        <NoteField
          key={`note-${world.id}`}
          worldId={world.id}
          note={world.note}
          busy={busy}
          onSave={onNote}
        />
      )}

      <section>
        <h3>Description</h3>
        <p className="description">{world.description || (preview ? "No description." : "No description cached.")}</p>
      </section>

      <dl className="facts">
        <div>
          <dt>Platforms</dt>
          <dd>{world.platforms.length ? world.platforms.map(platformLabel).join(", ") : "Unknown"}</dd>
        </div>
        <div>
          <dt>Visibility</dt>
          <dd>{releaseStatusLabel(world.releaseStatus)}</dd>
        </div>
        <div>
          <dt>Capacity</dt>
          <dd>{capacityText(world)}</dd>
        </div>
        <div>
          <dt>Visits</dt>
          <dd>{formatCount(world.visits)}</dd>
        </div>
        <div>
          <dt>Your visits</dt>
          <dd>{visitText(world)}</dd>
        </div>
        <div>
          <dt>Time spent</dt>
          <dd>
            {formatDuration(visits?.totalMs ?? null)}
            {visits && visits.timedCount > 0 && visits.timedCount < visits.count ? (
              <span className="muted"> · {visits.timedCount} of {visits.count} timed</span>
            ) : null}
          </dd>
        </div>
        <div>
          <dt>Favorites</dt>
          <dd>{formatCount(world.apiFavoriteCount)}</dd>
        </div>
        {preview ? null : (
          <div>
            <dt>Added</dt>
            <dd>{formatWhen(world.addedAt)}</dd>
          </div>
        )}
        <div>
          <dt>Created</dt>
          <dd>{formatWhen(world.createdAt)}</dd>
        </div>
        <div>
          <dt>Labs published</dt>
          <dd>{formatWhen(world.labsPublicationDate)}</dd>
        </div>
        <div>
          <dt>Published</dt>
          <dd>{formatWhen(world.publicationDate)}</dd>
        </div>
        <div>
          <dt>Updated</dt>
          <dd>{formatWhen(world.updatedAt)}</dd>
        </div>
        {preview ? null : (
          <div>
            <dt>Last refresh</dt>
            <dd>{formatWhen(world.lastRefreshedAt)}</dd>
          </div>
        )}
        <div>
          <dt>World ID</dt>
          <dd className="mono">{world.id}</dd>
        </div>
        <div>
          <dt>Author ID</dt>
          <dd className="mono">{world.authorId || "Unknown"}</dd>
        </div>
      </dl>

      <section className="api-tags-section">
        {world.apiTags.length === 0 ? (
          <p className="muted">No VRChat tags cached.</p>
        ) : (
          <div className="tag-pills">
            {world.apiTags.map((tag) => (
              <button
                type="button"
                className="tag-pill api"
                key={tag}
                aria-label={tag}
                onClick={(event) => onFilterTag(tag, event.ctrlKey || event.metaKey)}
              >
                <TagName name={tag} />
              </button>
            ))}
          </div>
        )}
      </section>

      {video ? (
        <button type="button" className="secondary wide" onClick={() => void openExternal(video)}>
          YouTube preview
        </button>
      ) : null}

      {preview ? null : (
        <button
          type="button"
          className="danger"
          disabled={busy}
          onClick={() => {
            if (!confirmRemove) {
              setConfirmRemove(true);
              return;
            }
            onDelete(world.id);
          }}
        >
          {confirmRemove ? "Confirm remove" : "Remove from library"}
        </button>
      )}
    </aside>
  );
}

function WorldPicturesStrip({
  pictures,
  total,
  onOpenPicture,
  onOpenWorldGallery,
}: {
  pictures: Picture[];
  total: number;
  onOpenPicture?: (path: string) => void;
  onOpenWorldGallery?: () => void;
}) {
  // The strip is small enough to ask for all of it at once; the reply fills the
  // same cache the gallery uses, so nothing is rendered twice. `false` because
  // the drawer does not own the viewport queue.
  useEffect(() => {
    requestThumbs(pictures.map((picture) => picture.path), false);
  }, [pictures]);

  function open(path: string) {
    if (onOpenPicture) {
      onOpenPicture(path);
    }
  }

  const count = total.toLocaleString();

  return (
    <section className="world-pictures">
      <h3>
        {onOpenWorldGallery ? (
          <button
            type="button"
            className="world-pictures-link"
            onClick={onOpenWorldGallery}
          >
            Pictures <span className="muted">· {count}</span>
          </button>
        ) : (
          <>
            Pictures <span className="muted">· {count}</span>
          </>
        )}
      </h3>
      <div className="world-shot-strip">
        {pictures.map((picture) => (
          <WorldShot key={picture.path} picture={picture} onOpen={() => open(picture.path)} />
        ))}
      </div>
    </section>
  );
}

function WorldShot({ picture, onOpen }: { picture: Picture; onOpen: () => void }) {
  // Keyed on the tile path so a fresh tile after a broken one gets its own chance.
  const { thumb, failed, version } = useThumb(picture.path, picture.thumb);
  const aspect = `${picture.width || 16} / ${picture.height || 10}`;
  const title = picture.worldName || picture.fileName;
  const letter = (title || "?").slice(0, 1).toUpperCase();
  return (
    <button
      type="button"
      className="world-shot"
      data-picture-path={picture.path}
      style={{ aspectRatio: aspect }}
      title={title}
      aria-label={title}
      onClick={onOpen}
    >
      {failed ? (
        <TileLetter letter={letter} failed fill />
      ) : thumb ? (
        <img
          className="thumb fill"
          alt=""
          src={thumbSrc(thumb, version)}
          loading="lazy"
          decoding="async"
          onError={(event) => {
            reportThumbError(picture.path, event.currentTarget);
          }}
        />
      ) : (
        <TileLetter letter={letter} failed={false} fill />
      )}
    </button>
  );
}

/**
 * A local note on a world.
 *
 * Saved explicitly rather than on every keystroke: writing through on each
 * character would put a database write and a full world reload behind the
 * cursor. Enter saves, Shift+Enter breaks the line, Escape reverts.
 */
function NoteField({
  worldId,
  note,
  busy,
  onSave,
}: {
  worldId: string;
  note: string;
  busy: boolean;
  onSave: (id: string, note: string) => void;
}) {
  const [draft, setDraft] = useState(note);
  const [editing, setEditing] = useState(false);

  const dirty = draft !== note;

  function commit() {
    if (dirty && !busy) {
      onSave(worldId, draft);
    }
    setEditing(false);
  }

  function cancel() {
    setDraft(note);
    setEditing(false);
  }

  return (
    <section className="note-field">
      <h3>Notes</h3>
      <textarea
        value={draft}
        rows={3}
        spellCheck={false}
        onFocus={() => setEditing(true)}
        onChange={(event) => setDraft(event.target.value)}
        onBlur={commit}
        onKeyDown={(event) => {
          if (event.key === "Enter" && !event.shiftKey) {
            event.preventDefault();
            commit();
            event.currentTarget.blur();
          } else if (event.key === "Escape") {
            event.preventDefault();
            cancel();
            event.currentTarget.blur();
          }
        }}
      />
      {editing && dirty ? (
        <p className="hint note-status">
          Enter saves · Shift+Enter for a new line · Esc discards
        </p>
      ) : null}
    </section>
  );
}

function capacityText(world: World): string {
  if (world.capacity == null && world.recommendedCapacity == null) {
    return "Unknown";
  }
  if (world.capacity != null && world.recommendedCapacity != null) {
    return `${world.capacity} (recommended ${world.recommendedCapacity})`;
  }
  if (world.capacity != null) {
    return String(world.capacity);
  }
  return `Recommended ${world.recommendedCapacity}`;
}
