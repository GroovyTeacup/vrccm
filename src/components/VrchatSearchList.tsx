import { useState } from "react";

import { formatCount, platformLabel } from "../format";
import type { VrchatWorldHit } from "../types";

type Props = {
  query: string;
  hits: VrchatWorldHit[];
  loading: boolean;
  error: string | null;
  hasMore: boolean;
  addingId: string | null;
  openingId: string | null;
  selectedId: string | null;
  onAdd: (hit: VrchatWorldHit) => void;
  onOpen: (hit: VrchatWorldHit) => void;
  onMore: () => void;
  onOpenSettings: () => void;
};

export function VrchatSearchList({
  query,
  hits,
  loading,
  error,
  hasMore,
  addingId,
  openingId,
  selectedId,
  onAdd,
  onOpen,
  onMore,
  onOpenSettings,
}: Props) {
  if (needsSignIn(error)) {
    return (
      <div className="empty">
        <p>Sign in to search VRChat by name.</p>
        <button type="button" className="primary" onClick={onOpenSettings}>
          Sign in
        </button>
      </div>
    );
  }
  if (error && hits.length === 0 && !hasMore) {
    return <p className="banner">{error}</p>;
  }
  if (query.trim().length < 2) {
    return <div className="empty">Type a world name to search VRChat.</div>;
  }
  if (loading && hits.length === 0) {
    return <div className="empty">Searching VRChat…</div>;
  }
  if (!loading && hits.length === 0 && !hasMore) {
    return <div className="empty">No public worlds matched.</div>;
  }
  return (
    <div className="remote-list">
      {error ? <p className="banner">{error}</p> : null}
      {hits.map((hit) => {
        const author = hit.authorName || hit.authorId;
        return (
          <div
            key={hit.id}
            className={hit.id === selectedId ? "remote-row selected" : "remote-row"}
            onClick={() => onOpen(hit)}
          >
            <RemoteThumb name={hit.name || hit.id} url={hit.thumbnailUrl} />
            <div className="row-text">
              <div className="row-title">{hit.name || hit.id}</div>
              {author ? <div className="row-author">{author}</div> : null}
              {hit.description ? <p className="remote-desc">{hit.description}</p> : null}
              {meta(hit) ? <div className="remote-meta">{meta(hit)}</div> : null}
              {hit.authorTags.length > 0 ? (
                <div className="remote-tags">
                  {hit.authorTags.map((tag) => (
                    <span key={tag} className="tag-pill api">
                      {tag}
                    </span>
                  ))}
                </div>
              ) : null}
              {counts(hit) ? <div className="remote-counts">{counts(hit)}</div> : null}
            </div>
            {hit.inLibrary ? (
              <button
                type="button"
                onClick={(event) => {
                  event.stopPropagation();
                  onOpen(hit);
                }}
              >
                {openingId === hit.id ? "Opening…" : "In library"}
              </button>
            ) : (
              <button
                type="button"
                className="primary"
                disabled={addingId === hit.id}
                onClick={(event) => {
                  event.stopPropagation();
                  onAdd(hit);
                }}
              >
                {addingId === hit.id ? "Adding…" : "Add"}
              </button>
            )}
          </div>
        );
      })}
      {hasMore ? (
        <button type="button" className="remote-more" disabled={loading} onClick={onMore}>
          {loading ? "Loading…" : "More"}
        </button>
      ) : null}
    </div>
  );
}

function RemoteThumb({ name, url }: { name: string; url: string }) {
  const [failed, setFailed] = useState(false);
  if (!url || failed) {
    const letter = (name || "?").slice(0, 1).toUpperCase();
    return <div className="thumb placeholder">{letter}</div>;
  }
  return <img className="thumb" alt="" src={url} onError={() => setFailed(true)} />;
}

function meta(hit: VrchatWorldHit): string {
  const published = hit.publicationDate ? new Date(hit.publicationDate) : null;
  const publishedLabel =
    published && !Number.isNaN(published.getTime()) ? `Published ${published.toLocaleDateString()}` : null;
  return [
    hit.platforms.length > 0 ? hit.platforms.map(platformLabel).join(", ") : null,
    hit.capacity != null ? `${hit.capacity} players` : null,
    publishedLabel,
  ]
    .filter((part) => part != null)
    .join(" · ");
}

function counts(hit: VrchatWorldHit): string {
  const parts = [
    hit.favorites != null ? `${formatCount(hit.favorites)} favorites` : null,
    hit.visits != null ? `${formatCount(hit.visits)} visits` : null,
  ].filter((part) => part != null);
  return parts.join(" · ");
}

function needsSignIn(error: string | null): boolean {
  if (!error) {
    return false;
  }
  return error.startsWith("Sign in") || error.includes("rejected the auth cookie");
}
