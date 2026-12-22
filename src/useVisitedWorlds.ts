import { useEffect, useMemo, useRef, useState } from "react";
import { visitsRecent } from "./api";
import type { RecentVisit, VisitSort } from "./types";

const byName = new Intl.Collator(undefined, { sensitivity: "accent" });

function compareVisits(a: RecentVisit, b: RecentVisit, { key, inverted }: VisitSort): number {
  const direction = inverted ? -1 : 1;
  const recent = a.lastAt === b.lastAt ? 0 : a.lastAt < b.lastAt ? 1 : -1;
  let order: number;
  switch (key) {
    case "visited":
      order = recent;
      break;
    case "myvisits":
      order = b.count - a.count || recent;
      break;
    case "timespent":
      // As in Library, untimed visits stay last even when inverted.
      if ((a.totalMs === 0) !== (b.totalMs === 0)) return a.totalMs ? -1 : 1;
      order = b.totalMs - a.totalMs || recent;
      break;
    case "photos":
      order = b.photoCount - a.photoCount;
      break;
    case "name":
      if ((a.worldName === a.worldId) !== (b.worldName === b.worldId)) return a.worldName === a.worldId ? 1 : -1;
      order = byName.compare(a.worldName, b.worldName);
      break;
  }
  return direction * order || a.worldId.localeCompare(b.worldId);
}

export function useVisitedWorlds(active: boolean, query: string, sort: VisitSort, revision: number, visitTick: number) {
  const [recentVisits, setRecentVisits] = useState<RecentVisit[] | null>(null);
  const [visitError, setVisitError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState<{ revision: number; visitTick: number } | null>(null);

  const generation = useRef(0);

  // A saved history step can reopen before the next read, even if the
  // mutation happened in Library while Visited was inactive.
  function updateMembership(ids: Set<string>, inLibrary: boolean) {
    generation.current++;
    setRecentVisits((rows) => rows?.map((row) =>
      ids.has(row.worldId)
        ? { ...row, inLibrary, thumbnailPath: null, thumbnailImageUrl: null }
        : row,
    ) ?? null);
  }

  useEffect(() => {
    if (!active) return;
    const request = ++generation.current;
    setVisitError(null);
    visitsRecent("all")
      .then((rows) => {
        if (request !== generation.current) return;
        setRecentVisits(rows);
        setLoaded({ revision, visitTick });
      })
      .catch((reason: unknown) => {
        if (request === generation.current) {
          setVisitError(reason instanceof Error ? reason.message : String(reason));
        }
      });
    return () => { generation.current++; };
  }, [active, revision, visitTick]);

  const visitedWorlds = useMemo(() => {
    const term = query.trim().toLowerCase();
    const matches = (recentVisits ?? []).filter(({ worldName, worldId }) =>
      !term || worldName.toLowerCase().includes(term) || worldId.toLowerCase().includes(term),
    );
    // The database already returns the default ordering.
    if (sort.key === "visited" && !sort.inverted) return matches;
    return matches.sort((a, b) => compareVisits(a, b, sort));
  }, [recentVisits, query, sort]);

  const visitsReady = !visitError && loaded?.revision === revision && loaded.visitTick === visitTick;
  return { recentVisits, visitedWorlds, visitError, visitsReady, updateMembership };
}
