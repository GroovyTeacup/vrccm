import { useEffect, useMemo, useRef, useState } from "react";
import { visitsRecent } from "./api";
import type { RecentVisit } from "./types";

export function useVisitedWorlds(active: boolean, query: string, revision: number, visitTick: number) {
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
    if (!term) return recentVisits ?? [];
    return (recentVisits ?? []).filter(({ worldName, worldId }) =>
      worldName.toLowerCase().includes(term) || worldId.toLowerCase().includes(term),
    );
  }, [recentVisits, query]);

  const visitsReady = !visitError && loaded?.revision === revision && loaded.visitTick === visitTick;
  return { recentVisits, visitedWorlds, visitError, visitsReady, updateMembership };
}
