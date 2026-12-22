import type { CSSProperties } from "react";
import { useVisitThumbnail } from "../useVisitThumbnail";
import { isCanonicalWorldId, visitText } from "../format";

import type { RecentVisit } from "../types";
import { Thumb } from "./Thumb";
import { WorldLaunchButton } from "./WorldLaunchButton";


export function VisitedWorld({ visit, gallery, style, selected, onSelect, onOpenInGame, onAdd, adding }: {
  visit: RecentVisit;
  gallery?: boolean;
  style: CSSProperties;
  selected: boolean;
  onSelect: (id: string) => void;
  onOpenInGame: (id: string) => void;
  onAdd: (id: string) => void;
  adding: boolean;
}) {
  const { worldId: id, worldName: name, thumbnailImageUrl } = visit;
  const { node, path, repaired, onLocalError } = useVisitThumbnail(visit);

  const info = visitText({ visitCount: visit.count, lastVisitedAt: visit.lastAt });
  const thumb = (
    <Thumb
      key={repaired ? "repaired" : "initial"}
      fill={gallery}
      world={{ id, name, thumbnailPath: path, thumbnailImageUrl: thumbnailImageUrl ?? "" }}
      onLocalError={onLocalError}
    />
  );
  return (
    <div ref={node} data-world-id={id} style={style} className={`${gallery ? "card" : "row"} visited-world${selected ? " selected" : ""}`}>
      <button type="button" className={gallery ? "card-open" : "visit-open"} onClick={() => onSelect(id)} title={`${name} · ${info}`}>
        {thumb}
        <span className={gallery ? "card-caption" : "row-text"}>
          <span className={gallery ? "card-name" : "row-title"}>{name}</span>
          <span className={gallery ? "card-sub" : "muted"}>{info}</span>
        </span>
      </button>
      <div className={gallery ? undefined : "row-actions"}>
        {isCanonicalWorldId(id) && (
          <WorldLaunchButton gallery={gallery} title={name} onLaunch={() => onOpenInGame(id)} />
        )}
        {!visit.inLibrary && (
          <button type="button" className="visit-add" title="Add to library" aria-label={`Add ${name} to library`} disabled={adding} onClick={() => onAdd(id)}>
            {adding ? "Adding…" : gallery ? "+ Add" : "Add to library"}
          </button>
        )}
      </div>
    </div>
  );
}
