import { useCallback, useEffect, useRef, useState } from "react";
import { authAccount, worldsVrchatSearch } from "./api";
import { createSessionCache } from "./sessionCache";
import type { VrchatWorldHit, World } from "./types";
import { subscribeOwnUserId } from "./useOwnUserId";

type Page = {
  query: string;
  hits: VrchatWorldHit[];
  hasMore: boolean;
  nextOffset: number;
};

// Rust requests one extra record to determine hasMore, but consumes 20 API
// positions even if malformed entries were dropped before reaching the UI.
const PAGE_SIZE = 20;

export function useRemoteWorlds(active: boolean, query: string, revision: number) {
  const pages = useRef(createSessionCache<Page>(10));
  const previews = useRef(createSessionCache<World>(20));
  const [page, setPage] = useState<Page | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [signedIn, setSignedIn] = useState<boolean | null>(null);
  const [generation, setGeneration] = useState(0);
  const account = useRef<string | null>(null);
  const request = useRef(0);
  const authRequest = useRef(0);

  const invalidate = useCallback(() => {
    request.current++;
    pages.current.clear();
    previews.current.clear();
    setPage(null);
    setGeneration((value) => value + 1);
  }, []);

  useEffect(() => subscribeOwnUserId(() => {
    authRequest.current++;
    account.current = null;
    setSignedIn(null);
    invalidate();
  }), [invalidate]);

  const lastRevision = useRef(revision);
  useEffect(() => {
    if (lastRevision.current !== revision) {
      lastRevision.current = revision;
      invalidate();
    }
  }, [revision, invalidate]);

  useEffect(() => {
    const owner = ++authRequest.current;
    if (!active) {
      setSignedIn(null);
      return;
    }
    authAccount().catch(() => null).then((result) => {
      if (owner !== authRequest.current) return;
      const id = result?.userId ?? null;
      if (account.current !== null && account.current !== id) invalidate();
      account.current = id;
      setSignedIn(id !== null);
    });
    return () => { authRequest.current++; };
  }, [active, generation, invalidate]);

  const fetchPage = useCallback(async (term: string, previous?: Page) => {
    const owner = ++request.current;
    const offset = previous?.nextOffset ?? 0;
    setLoading(true);
    setError(null);
    try {
      const result = await worldsVrchatSearch(term, offset);
      if (owner !== request.current) return;
      const next = {
        query: term,
        hits: previous ? [...previous.hits, ...result.hits] : result.hits,
        hasMore: result.hasMore,
        nextOffset: offset + PAGE_SIZE,
      };
      pages.current.set(term, next);
      setPage(next);
    } catch (reason) {
      if (owner === request.current) setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      if (owner === request.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    const searchable = active && signedIn && query.length >= 2;
    const cached = searchable ? pages.current.get(query) : undefined;
    setPage(cached ?? null);
    setError(null);
    setLoading(false);
    if (searchable && !cached) void fetchPage(query);
    // Also cancel pagination on cache hits, empty queries and source changes.
    return () => { request.current++; };
  }, [active, query, signedIn, generation, fetchPage]);

  function membershipChanged(ids: Set<string>, inLibrary: boolean) {
    for (const id of ids) previews.current.delete(id);
    const current = pages.current.get(query);
    pages.current.clear();
    request.current++;
    if (current) {
      pages.current.set(query, {
        ...current,
        hits: current.hits.map((hit) => ids.has(hit.id) ? { ...hit, inLibrary } : hit),
      });
    }
    setGeneration((value) => value + 1);
  }

  const current = active && signedIn && page?.query === query ? page : null;
  return {
    signedIn, loading, error, previews, generation, invalidate, membershipChanged,
    hits: current?.hits ?? [],
    hasMore: current?.hasMore ?? false,
    loadMore() {
      if (current?.hasMore && !loading) void fetchPage(query, current);
    },
  };
}
