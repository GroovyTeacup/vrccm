import { useEffect, useRef, useState } from "react";
import { worldThumbnail } from "./api";
import { isCanonicalWorldId } from "./format";
import type { RecentVisit } from "./types";

// The virtualizer mounts offscreen rows too. Serialize visible misses and
// recheck visibility before each request so a fling skips abandoned cards.
let thumbnailQueue = Promise.resolve();

export function useVisitThumbnail({ worldId, thumbnailPath, thumbnailImageUrl }: RecentVisit) {
  const node = useRef<HTMLDivElement>(null);
  const source = JSON.stringify([worldId, thumbnailPath, thumbnailImageUrl]);
  const [lookup, setLookup] = useState<{ source: string; path: string | null } | null>(null);
  const current = lookup?.source === source ? lookup : null;
  if (lookup && !current) setLookup(null);

  const repair = !!thumbnailPath && !!current;
  const needsLookup = !current?.path && (repair || (!thumbnailPath && !thumbnailImageUrl));
  useEffect(() => {
    if (!node.current || !needsLookup || !isCanonicalWorldId(worldId)) return;
    let visible = false;
    let disposed = false;
    let queued = false;
    const observer = new IntersectionObserver(([entry]) => {
      visible = !!entry?.isIntersecting;
      if (!visible || queued || disposed) return;
      queued = true;
      thumbnailQueue = thumbnailQueue.then(async () => {
        if (disposed || !visible) {
          queued = false;
          return;
        }
        // A failed saved path gets one repair attempt, even if the remote
        // fallback works. Only ordinary misses may retry on later visibility.
        if (repair) observer.disconnect();
        const result = await worldThumbnail(worldId, repair).catch(() => null);
        if (result && !disposed) setLookup({ source, path: result });
        if (!repair && !result) queued = false;
      });
    });
    observer.observe(node.current);
    return () => {
      disposed = true;
      observer.disconnect();
    };
  }, [worldId, source, needsLookup, repair]);

  return {
    node,
    path: current?.path ?? thumbnailPath,
    // A successful repair may replace the bytes at the very same path.
    repaired: repair && !!current?.path,
    onLocalError: thumbnailPath && !current ? () => setLookup({ source, path: null }) : undefined,
  };
}
