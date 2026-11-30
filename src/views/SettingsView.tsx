import { useEffect, useRef, useState } from "react";

import { pageScrollKey } from "../keyboardScroll";

import { settingsGet, settingsSet, settingsTest } from "../api";
import { ImportDialog } from "../components/ImportDialog";
import { AccountPanel } from "../components/AccountPanel";
import { VrcxPanel } from "../components/VrcxPanel";
import { resetOwnUserId } from "../useOwnUserId";
import type { TagMap } from "../types";

type MapRow = TagMap & { key: number };

let nextMapKey = 1;

function rowFrom(map: TagMap): MapRow {
  const key = nextMapKey;
  nextMapKey += 1;
  return { ...map, key };
}

export function SettingsView({ active }: { active: boolean }) {
  const panelRef = useRef<HTMLElement>(null);
  const [authCookie, setAuthCookie] = useState("");
  const [twoFactorCookie, setTwoFactorCookie] = useState("");
  const [tagMaps, setTagMaps] = useState<MapRow[]>([]);
  const [pictureFolders, setPictureFolders] = useState<string[]>([]);
  const [autoAddWorlds, setAutoAddWorlds] = useState(false);
  const [worldId, setWorldId] = useState("");
  const [loadError, setLoadError] = useState<string | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [importOpen, setImportOpen] = useState(false);
  /** The cookie boxes are an escape hatch, not the normal path. */
  const [manualCookies, setManualCookies] = useState(false);

  useEffect(() => {
    if (!active) {
      return;
    }
    function onKey(event: KeyboardEvent) {
      pageScrollKey(event, panelRef.current);
    }
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [active]);

  useEffect(() => {
    let cancelled = false;
    settingsGet()
      .then((settings) => {
        if (cancelled) {
          return;
        }
        setAuthCookie(settings.authCookie);
        setTwoFactorCookie(settings.twoFactorCookie);
        setTagMaps((settings.tagMaps ?? []).map(rowFrom));
        setPictureFolders(settings.pictureFolders ?? []);
        setAutoAddWorlds(settings.autoAddWorlds ?? false);
        setLoadError(settings.loadError);
      })
      .catch((reason: unknown) => {
        if (!cancelled) {
          setLoadError(reason instanceof Error ? reason.message : "Couldn't read settings.");
        }
      });
    return () => {
      cancelled = true;
    };
  }, []);

  function mapsToSave(): TagMap[] {
    return tagMaps.map(({ authorTag, userTag }) => ({ authorTag, userTag }));
  }

  async function persistSettings() {
    const settings = await settingsSet(authCookie, twoFactorCookie, mapsToSave(), pictureFolders, autoAddWorlds);
    setAuthCookie(settings.authCookie);
    setTwoFactorCookie(settings.twoFactorCookie);
    setTagMaps((settings.tagMaps ?? []).map(rowFrom));
    setPictureFolders(settings.pictureFolders ?? []);
    setAutoAddWorlds(settings.autoAddWorlds ?? false);
    setLoadError(settings.loadError);
  }

  async function save() {
    setBusy(true);
    try {
      await persistSettings();
      setStatus("Saved.");
    } catch (reason) {
      setStatus(reason instanceof Error ? reason.message : "Couldn't save settings.");
    } finally {
      setBusy(false);
    }
  }

  /**
   * Rust writes the cookie when a sign-in succeeds, so the local copy has to be
   * re-read. The cached user id is dropped too: it is what non-public launch
   * URLs are built from, and it would otherwise still be the old account's.
   */
  async function refreshAfterSignIn() {
    resetOwnUserId();
    try {
      const settings = await settingsGet();
      setAuthCookie(settings.authCookie);
      setTwoFactorCookie(settings.twoFactorCookie);
    } catch {
      // The panel reports its own errors; a stale copy here is harmless.
    }
  }

  async function testFetch() {
    if (!worldId.trim()) {
      setStatus("Enter a world id to test.");
      return;
    }
    setBusy(true);
    try {
      await settingsSet(authCookie, twoFactorCookie, mapsToSave(), pictureFolders, autoAddWorlds);
      const result = await settingsTest(worldId.trim());
      setStatus(result.ok && result.name ? `${result.message} ${result.name}` : result.message);
    } catch (reason) {
      setStatus(reason instanceof Error ? reason.message : "The test failed.");
    } finally {
      setBusy(false);
    }
  }

  function updateMap(key: number, patch: Partial<TagMap>) {
    setTagMaps((current) => current.map((row) => (row.key === key ? { ...row, ...patch } : row)));
  }

  return (
    <section className="settings" ref={panelRef}>
      <h1>Settings</h1>
      <AccountPanel onSignedIn={() => void refreshAfterSignIn()} />

      <details
        className="manual-cookies"
        open={manualCookies}
        onToggle={(event) => setManualCookies((event.target as HTMLDetailsElement).open)}
      >
        <summary>Advanced: paste a cookie instead</summary>
        <p className="hint">
          Only needed if signing in with a username and password is not possible or desirable.
        </p>
        <label>
          Auth cookie
          <textarea
            value={authCookie}
            spellCheck={false}
            autoComplete="off"
            rows={4}
            onChange={(event) => setAuthCookie(event.target.value)}
          />
        </label>
        <label>
          twoFactorAuth cookie
          <textarea
            value={twoFactorCookie}
            spellCheck={false}
            autoComplete="off"
            rows={3}
            onChange={(event) => setTwoFactorCookie(event.target.value)}
          />
        </label>
        <button type="button" className="secondary" disabled={busy} onClick={() => void save()}>
          Save cookies
        </button>
      </details>
      {loadError ? <p className="banner">{loadError}</p> : null}

      <h2>Auto-map tags</h2>
      <p className="hint">
        When a world is added or refreshed, a matching author tag adds the user tag. chill matches author_tag_chill.
        Tags you set by hand stay put.
      </p>
      {tagMaps.map((row) => (
        <div className="tag-map" key={row.key}>
          <input
            value={row.authorTag}
            placeholder="Author tag"
            aria-label="Author tag"
            spellCheck={false}
            onChange={(event) => updateMap(row.key, { authorTag: event.target.value })}
          />
          <span className="muted" aria-hidden="true">
            →
          </span>
          <input
            value={row.userTag}
            placeholder="User tag"
            aria-label="User tag"
            spellCheck={false}
            onChange={(event) => updateMap(row.key, { userTag: event.target.value })}
          />
          <button
            type="button"
            className="secondary"
            onClick={() => setTagMaps((current) => current.filter((item) => item.key !== row.key))}
          >
            Remove
          </button>
        </div>
      ))}
      <div className="action-row">
        <button
          type="button"
          className="secondary"
          onClick={() => setTagMaps((current) => [...current, rowFrom({ authorTag: "", userTag: "" })])}
        >
          Add mapping
        </button>
      </div>

      <h2>Picture folders</h2>
      <p className="hint">
        VRCCM indexes every image in these folders. The usual VRChat folder is Pictures\VRChat under your user profile.
      </p>
      {pictureFolders.map((folder, index) => (
        <div className="folder-row" key={index}>
          <input
            value={folder}
            spellCheck={false}
            aria-label="Picture folder"
            placeholder="%USERPROFILE%\Pictures\VRChat"
            onChange={(event) =>
              setPictureFolders((current) =>
                current.map((item, itemIndex) => (itemIndex === index ? event.target.value : item)),
              )
            }
          />
          <button
            type="button"
            className="secondary"
            onClick={() => setPictureFolders((current) => current.filter((_, itemIndex) => itemIndex !== index))}
          >
            Remove
          </button>
        </div>
      ))}
      <h2>Auto-add worlds</h2>
      <p className="hint">
        When a new screenshot is indexed in a world that is not in the library yet, add it. A world that cannot be
        fetched is saved with the name from the log so it can be refreshed later.
      </p>
      <label className="toggle-row">
        <input
          type="checkbox"
          checked={autoAddWorlds}
          onChange={(event) => setAutoAddWorlds(event.target.checked)}
        />
        <span>Add the world when a screenshot is taken there</span>
      </label>

      <div className="action-row">
        <button type="button" className="secondary" onClick={() => setPictureFolders((current) => [...current, ""])}>
          Add folder
        </button>
        <button type="button" className="primary" disabled={busy} onClick={() => void save()}>
          Save
        </button>
      </div>

      <h2>Test the connection</h2>
      <p className="hint">Fetches one world and does not add it to the library.</p>
      <label>
        World id or link
        <input value={worldId} onChange={(event) => setWorldId(event.target.value)} />
      </label>
      <button type="button" className="secondary" disabled={busy} onClick={() => void testFetch()}>
        Test
      </button>
      {status ? <p className="notice">{status}</p> : null}

      <h2>Import worlds</h2>
      <p className="hint">
        Paste a list of world ids or links, one per line, or a VRCX export. Each imported world can start with the tags
        you choose.
      </p>
      <button type="button" className="secondary" onClick={() => setImportOpen(true)}>
        Import worlds
      </button>
      {importOpen ? <ImportDialog onClose={() => setImportOpen(false)} onPrepare={persistSettings} /> : null}

      <VrcxPanel onImported={() => setStatus("Visit history imported.")} />
    </section>
  );
}
