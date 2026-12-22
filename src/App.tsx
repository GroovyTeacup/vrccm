import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import { NavigationBar } from "./components/NavigationBar";
import { createPicturesState, createWorldsState, latestIn, worldPicturesState } from "./navigation";
import { useNavigation } from "./useNavigation";
import { PicturesView } from "./views/PicturesView";
import { SettingsView } from "./views/SettingsView";
import { WorldsView } from "./views/WorldsView";

export function App() {
  const nav = useNavigation();
  const [worldsRevision, setWorldsRevision] = useState(0);
  const { history, navigate, section, current, applyToken } = nav;

  /**
   * A world detail opens on top of the Worlds context you last had: its
   * filters, plus this world selected. The view resolves the world by id, so a
   * world outside those filters still opens.
   */
  const openWorld = useCallback(
    (id: string, name: string | null = null) => {
      const base = latestIn(history, "worlds");
      const state = base && base.section === "worlds" ? base.state : createWorldsState();
      navigate(
        {
          section: "worlds",
          state: {
            ...state,
            selectedId: id,
            selectedName: name,
            previewId: null,
            lastSelectedId: id,
            // This world was not the one that step had open, so the panel starts
            // at the top instead of inheriting a neighbour's scroll position.
            drawerScroll: 0,
          },
        },
        { apply: true, parent: nav.entryId },
      );
    },
    [history, navigate, nav.entryId],
  );

  /**
   * A photo from the headset opens over the
   * Pictures context you last had. `externalOpen` tells the viewer to resolve
   * the file on its own, because the gallery's filters may not contain it.
   */
  const openHeadsetPicture = useCallback(
    (path: string) => {
      const base = latestIn(history, "pictures");
      const state = base && base.section === "pictures" ? base.state : createPicturesState();
      const title = path.split(/[\\/]/).pop() || path;
      navigate(
        {
          section: "pictures",
          state: {
            ...state,
            openPath: path,
            openTitle: title,
            lastPath: path,
            externalOpen: true,
            // This photo is not the one that step had open, so its details
            // panel starts at the top rather than at a neighbour's offset.
            detailScroll: 0,
          },
        },
        { apply: true, parent: nav.entryId },
      );
    },
    [history, navigate, nav.entryId],
  );

  const openPictureRef = useRef(openHeadsetPicture);
  openPictureRef.current = openHeadsetPicture;

  /**
   * Open a picture because the headset asked for it.
   *
   * The overlay's "Open in App" pill runs entirely on the Rust side, which
   * cannot know where the window is, so it emits the path and this is the one
   * place that decides what that means. The window may have been destroyed
   * while headless, in which case this listener is not mounted yet — hence the
   * parked click being claimed on mount rather than only on the event.
   */
  useEffect(() => {
    const unlisten = listen<string>("vr-open-picture", (event) => {
      if (event.payload) {
        openPictureRef.current(event.payload);
      }
    });
    void invoke<string | null>("vr_take_pending_open")
      .then((path) => {
        if (path) {
          openPictureRef.current(path);
        }
      })
      .catch(() => {
        // Not in a VR build, or nothing pending: nothing to do.
      });
    return () => {
      void unlisten.then((off) => off());
    };
  }, []);

  /**
   * A world's gallery is a fresh Pictures context: only that world, the usual
   * sort, nothing inherited. The gallery you were in stays in history, so Back
   * returns to it with its filters and position intact.
   */
  const openWorldGallery = useCallback(
    (worldId: string, worldName: string | null = null, path?: string) => {
      navigate(
        {
          section: "pictures",
          state: worldPicturesState(worldId, worldName, path),
        },
        { apply: true },
      );
    },
    [navigate],
  );

  const bumpWorldsRevision = useCallback(() => setWorldsRevision((value) => value + 1), []);

  const worldsState = current && current.section === "worlds" ? current.state : null;
  const picturesState = current && current.section === "pictures" ? current.state : null;
  const settingsState = current && current.section === "settings" ? current.state : null;

  return (
    <div className="app">
      <nav className="rail" aria-label="Sections">
        <div className="brand">V</div>
        <button
          type="button"
          className={section === "worlds" ? "rail-btn active" : "rail-btn"}
          aria-label="Worlds"
          aria-pressed={section === "worlds"}
          onClick={() => nav.resumeSection("worlds")}
        >
          <WorldsIcon />
        </button>
        <button
          type="button"
          className={section === "pictures" ? "rail-btn active" : "rail-btn"}
          aria-label="Pictures"
          aria-pressed={section === "pictures"}
          onClick={() => nav.resumeSection("pictures")}
        >
          <PicturesIcon />
        </button>
        <button
          type="button"
          className={section === "settings" ? "rail-btn active" : "rail-btn"}
          aria-label="Settings"
          aria-pressed={section === "settings"}
          onClick={() => nav.resumeSection("settings")}
        >
          <SettingsIcon />
        </button>
      </nav>
      <main className="main">
        <NavigationBar nav={nav} />
        <div className="view" hidden={section !== "worlds"}>
          <WorldsView
            active={section === "worlds"}
            nav={nav}
            state={worldsState}
            token={applyToken}
            revision={worldsRevision}
            onOpenPicture={(path, id, name) => openWorldGallery(id, name, path)}
            onOpenWorldGallery={openWorldGallery}
            onOpenSettings={() => nav.resumeSection("settings")}
          />
        </div>
        <div className="view" hidden={section !== "pictures"}>
          <PicturesView
            active={section === "pictures"}
            nav={nav}
            state={picturesState}
            token={applyToken}
            onOpenWorld={openWorld}
            onWorldAdded={bumpWorldsRevision}
          />
        </div>
        <div className="view" hidden={section !== "settings"}>
          <SettingsView
            active={section === "settings"}
            nav={nav}
            state={settingsState}
            token={applyToken}
            onWorldsChanged={bumpWorldsRevision}
          />
        </div>
      </main>
    </div>
  );
}

function WorldsIcon() {
  return (
    <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true">
      <path
        fill="currentColor"
        d="M4 5h7v6H4V5zm9 0h7v6h-7V5zM4 13h7v6H4v-6zm9 0h7v6h-7v-6z"
      />
    </svg>
  );
}

function PicturesIcon() {
  return (
    <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true">
      <path
        fill="currentColor"
        d="M5 5h14a1 1 0 0 1 1 1v12a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1zm2.2 10.5 2.4-3 1.8 2.2 2.5-3.3 3.9 4.1H7.2zM9 9.5A1.5 1.5 0 1 0 9 6.5a1.5 1.5 0 0 0 0 3z"
      />
    </svg>
  );
}

function SettingsIcon() {
  return (
    <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true">
      <path
        fill="currentColor"
        d="M19.4 13.5a7.7 7.7 0 0 0 .1-1.5 7.7 7.7 0 0 0-.1-1.5l2-1.6-2-3.4-2.4 1a7.4 7.4 0 0 0-2.6-1.5L14 2h-4l-.4 2.5a7.4 7.4 0 0 0-2.6 1.5l-2.4-1-2 3.4 2 1.6a7.7 7.7 0 0 0-.1 1.5 7.7 7.7 0 0 0 .1 1.5l-2 1.6 2 3.4 2.4-1a7.4 7.4 0 0 0 2.6 1.5L10 22h4l.4-2.5a7.4 7.4 0 0 0 2.6-1.5l2.4 1 2-3.4-2-1.6zM12 15.5A3.5 3.5 0 1 1 12 8a3.5 3.5 0 0 1 0 7.5z"
      />
    </svg>
  );
}
