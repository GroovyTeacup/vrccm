import { Fragment, useEffect, useRef, useState } from "react";

import { pageScrollKey } from "../keyboardScroll";

import { settingsGet, settingsSet, settingsTest, type CookieUpdate } from "../api";
import { ImportDialog } from "../components/ImportDialog";
import { AccountPanel } from "../components/AccountPanel";
import { VrcxPanel } from "../components/VrcxPanel";
import type { SettingsState } from "../navigation";
import { restoreScroll } from "../scrollAnchor";
import type { Navigation } from "../useNavigation";
import { resetOwnUserId } from "../useOwnUserId";
import type { Settings, TagMap } from "../types";

type CookieStatus = Pick<Settings, "hasAuthCookie" | "hasTwoFactorCookie" | "cookieRevision">;

function cookiesOf({ hasAuthCookie, hasTwoFactorCookie, cookieRevision }: CookieStatus): CookieStatus {
  return { hasAuthCookie, hasTwoFactorCookie, cookieRevision };
}

function changed(previous: CookieStatus, next: CookieStatus) {
  return previous.cookieRevision !== next.cookieRevision ||
    previous.hasAuthCookie !== next.hasAuthCookie || previous.hasTwoFactorCookie !== next.hasTwoFactorCookie;
}

type MapRow = TagMap & { key: number };

let nextMapKey = 1;

function rowFrom(map: TagMap): MapRow {
  const key = nextMapKey;
  nextMapKey += 1;
  return { ...map, key };
}

export function SettingsView({
  active,
  nav,
  state,
  token,
  onWorldsChanged,
}: {
  active: boolean;
  nav: Navigation;
  /** The step to apply. Null while another section is showing. */
  state: SettingsState | null;
  /** Changes whenever `state` must be applied. */
  token: number;
  onWorldsChanged?: () => void;
}) {
  const panelRef = useRef<HTMLElement>(null);
  const [saved, setSaved] = useState<CookieStatus | null>(null);
  const [draft, setDraft] = useState<CookieUpdate>({});
  const [authBusy, setAuthBusy] = useState(false);
  const [authNotice, setAuthNotice] = useState<string | null>(null);
  const [refreshFailed, setRefreshFailed] = useState(false);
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
  const [accountRevision, setAccountRevision] = useState(0);
  const saveDisabled = busy || authBusy || !saved || refreshFailed;

  /**
   * Settings takes part in history by its scroll position only.
   *
   * Its form drafts stay out of snapshots on purpose: they are what the user is
   * half-way through typing, not a browsing context, and they hold credentials.
   * Signing in, saving and importing mutate the library immediately instead of
   * being replayed by a Back.
   */
  useEffect(
    () =>
      nav.registerCapture("settings", () => ({
        section: "settings",
        state: { scrollTop: panelRef.current?.scrollTop ?? 0 },
      })),
    [nav],
  );

  // A restore waits for the panel to be on screen: while another section is
  // up it is display:none and every scroll write clamps to 0.
  useEffect(() => {
    if (!state || !active) {
      return;
    }
    const handle = window.requestAnimationFrame(() => {
      restoreScroll(panelRef.current, { key: "", offset: 0, index: 0, scrollTop: state.scrollTop });
    });
    return () => window.cancelAnimationFrame(handle);
    // Keyed on the token: a step this view recorded itself is already applied.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [token, active]);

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
        setSaved(cookiesOf(settings));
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

  async function persistSettings(cookies?: CookieUpdate) {
    if (!saved || authBusy || refreshFailed) {
      throw new Error("Wait for the account settings to refresh before saving.");
    }
    const settings = await settingsSet(mapsToSave(), pictureFolders, autoAddWorlds, cookies);
    setSaved(cookiesOf(settings));
    if (cookies) setDraft({});
    setTagMaps((settings.tagMaps ?? []).map(rowFrom));
    setPictureFolders(settings.pictureFolders ?? []);
    setAutoAddWorlds(settings.autoAddWorlds ?? false);
    setLoadError(settings.loadError);
    if (changed(saved, settings)) {
      resetOwnUserId();
      setAccountRevision((value) => value + 1);
    }
  }

  async function save(cookies?: CookieUpdate) {
    setBusy(true);
    try {
      await persistSettings(cookies);
      setStatus("Saved.");
    } catch (reason) {
      setStatus(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  }

  async function refreshCookies(reconcile: boolean) {
    try {
      const next = cookiesOf(await settingsGet());
      setSaved(next);
      setRefreshFailed(false);
      // Verification can persist a device cookie before the profile fetch
      // fails. Logout can succeed locally but fail to release the remote slot.
      if (reconcile && saved && changed(saved, next)) {
        setDraft({});
        resetOwnUserId();
        setAccountRevision((value) => value + 1);
        return true;
      }
    } catch {
      setRefreshFailed(true);
    }
    return false;
  }

  async function runAuth<T>(action: () => Promise<T>): Promise<T> {
    setAuthBusy(true);
    setAuthNotice(null);
    try {
      const result = await action();
      // A challenge also writes a cookie. Invalidate before the read-back.
      resetOwnUserId();
      setDraft({});
      await refreshCookies(false);
      return result;
    } catch (reason) {
      if (await refreshCookies(true)) {
        // The panel that initiated this request is being replaced.
        setAuthNotice(reason instanceof Error ? reason.message : String(reason));
      }
      throw reason;
    } finally {
      setAuthBusy(false);
    }
  }

  function onSessionExpired() {
    if (saved?.hasAuthCookie) {
      setSaved({ ...saved, hasAuthCookie: false });
      resetOwnUserId();
    }
  }

  async function testFetch() {
    if (!worldId.trim()) {
      setStatus("Enter a world id to test.");
      return;
    }
    setBusy(true);
    try {
      await persistSettings();
      const result = await settingsTest(worldId.trim());
      setStatus(result.ok && result.name ? `${result.message} ${result.name}` : result.message);
    } catch (reason) {
      setStatus(reason instanceof Error ? reason.message : String(reason));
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
      {saved && (
        <AccountPanel
          key={accountRevision}
          busy={busy || authBusy || refreshFailed}
          runAuth={runAuth}
          onSessionExpired={onSessionExpired}
        />
      )}
      {authNotice && <p className="banner">{authNotice}</p>}
      {refreshFailed && (
        <p className="banner">
          Could not refresh account settings. <button type="button" onClick={() => void refreshCookies(true)}>Retry</button>
        </p>
      )}

      <details
        className="manual-cookies"
        open={manualCookies}
        onToggle={(event) => setManualCookies((event.target as HTMLDetailsElement).open)}
      >
        <summary>Advanced: paste a cookie instead</summary>
        <p className="hint">
          Saved values are hidden. Leave a field blank to keep its value, or select Clear to remove it.
          Use Save cookies to apply changes.
        </p>
        {([
          ["authCookie", "Auth cookie", saved?.hasAuthCookie, 4],
          ["twoFactorCookie", "twoFactorAuth cookie", saved?.hasTwoFactorCookie, 3],
        ] as const).map(([key, label, present, rows]) => (
          <Fragment key={key}>
            <label>
              {label}
              <textarea
                value={draft[key] ?? ""}
                placeholder={present ? "Saved" : "Not set"}
                disabled={saveDisabled || draft[key] === ""}
                spellCheck={false}
                autoComplete="off"
                rows={rows}
                onChange={(event) => setDraft({ ...draft, [key]: event.target.value || undefined })}
              />
            </label>
            {present && (
              <label className="toggle-row">
                <input
                  type="checkbox"
                  checked={draft[key] === ""}
                  disabled={saveDisabled}
                  onChange={(event) => setDraft({ ...draft, [key]: event.target.checked ? "" : undefined })}
                />
                Clear {label}
              </label>
            )}
          </Fragment>
        ))}
        <button
          type="button"
          className="secondary"
          disabled={saveDisabled || !Object.values(draft).some((value) => value === "" || value?.trim())}
          onClick={() => void save({
            authCookie: draft.authCookie === "" ? "" : draft.authCookie?.trim() || undefined,
            twoFactorCookie: draft.twoFactorCookie === "" ? "" : draft.twoFactorCookie?.trim() || undefined,
          })}
        >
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
        <button type="button" className="primary" disabled={saveDisabled} onClick={() => void save()}>
          Save
        </button>
      </div>

      <h2>Test the connection</h2>
      <p className="hint">Uses the saved connection to fetch one world without adding it to the library.</p>
      <label>
        World id or link
        <input value={worldId} onChange={(event) => setWorldId(event.target.value)} />
      </label>
      <button type="button" className="secondary" disabled={saveDisabled} onClick={() => void testFetch()}>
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
      {importOpen ? (
        <ImportDialog
          onClose={() => setImportOpen(false)}
          onPrepare={persistSettings}
          onWorldsChanged={onWorldsChanged}
        />
      ) : null}

      <VrcxPanel onVisitsChanged={onWorldsChanged} />
    </section>
  );
}
