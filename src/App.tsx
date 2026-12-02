import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

import { PicturesView } from "./views/PicturesView";
import { SettingsView } from "./views/SettingsView";
import { WorldsView } from "./views/WorldsView";

type View = "worlds" | "pictures" | "settings";

export function App() {
  const [view, setView] = useState<View>("worlds");
  const [worldFocus, setWorldFocus] = useState<string | null>(null);
  const [pictureFocus, setPictureFocus] = useState<string | null>(null);
  const [pictureWorldFocus, setPictureWorldFocus] = useState<string | null>(null);
  const [worldsRevision, setWorldsRevision] = useState(0);
  const openWorld = useCallback((id: string) => {
    setWorldFocus(id);
    setView("worlds");
  }, []);
  const openPicture = useCallback((path: string) => {
    setPictureFocus(path);
    setPictureWorldFocus(null);
    setView("pictures");
  }, []);

  /**
   * Open a picture because the headset asked for it.
   *
   * The overlay's "Open in App" pill runs entirely on the Rust side, which
   * cannot know which view the window is on, so it emits the path and this is
   * the single place that decides what that means. The window may have been
   * destroyed while headless, in which case this listener is not mounted yet —
   * hence the focus path being applied on mount rather than only on the event.
   */
  useEffect(() => {
    const unlisten = listen<string>("vr-open-picture", (event) => {
      if (event.payload) {
        openPicture(event.payload);
      }
    });
    // A click that arrived while the window did not exist is parked in Rust;
    // claim it on mount so opening the window later still lands on the picture.
    void invoke<string | null>("vr_take_pending_open")
      .then((path) => {
        if (path) {
          openPicture(path);
        }
      })
      .catch(() => {
        // Not in a VR build, or nothing pending: nothing to do.
      });
    return () => {
      void unlisten.then((off) => off());
    };
  }, [openPicture]);
  const openPictureWorld = useCallback((worldId: string) => {
    setPictureFocus(null);
    setPictureWorldFocus(worldId);
    setView("pictures");
  }, []);
  const clearWorldFocus = useCallback(() => setWorldFocus(null), []);
  const clearPictureFocus = useCallback(() => setPictureFocus(null), []);
  const clearPictureWorldFocus = useCallback(() => setPictureWorldFocus(null), []);
  const noteWorldAdded = useCallback(() => setWorldsRevision((value) => value + 1), []);

  return (
    <div className="app">
      <nav className="rail" aria-label="Sections">
        <div className="brand">V</div>
        <button
          type="button"
          className={view === "worlds" ? "rail-btn active" : "rail-btn"}
          aria-label="Worlds"
          aria-pressed={view === "worlds"}
          onClick={() => setView("worlds")}
        >
          <WorldsIcon />
        </button>
        <button
          type="button"
          className={view === "pictures" ? "rail-btn active" : "rail-btn"}
          aria-label="Pictures"
          aria-pressed={view === "pictures"}
          onClick={() => setView("pictures")}
        >
          <PicturesIcon />
        </button>
        <button
          type="button"
          className={view === "settings" ? "rail-btn active" : "rail-btn"}
          aria-label="Settings"
          aria-pressed={view === "settings"}
          onClick={() => setView("settings")}
        >
          <SettingsIcon />
        </button>
      </nav>
      <main className="main">
        <div className="view" hidden={view !== "worlds"}>
          <WorldsView
            active={view === "worlds"}
            focusId={worldFocus}
            onFocusHandled={clearWorldFocus}
            revision={worldsRevision}
            onOpenPicture={openPicture}
            onOpenWorldGallery={openPictureWorld}
            onOpenSettings={() => setView("settings")}
          />
        </div>
        <div className="view" hidden={view !== "pictures"}>
          <PicturesView
            active={view === "pictures"}
            focusPath={pictureFocus}
            onFocusHandled={clearPictureFocus}
            worldFocus={pictureWorldFocus}
            onWorldFocusHandled={clearPictureWorldFocus}
            onOpenWorld={openWorld}
            onWorldAdded={noteWorldAdded}
          />
        </div>
        <div className="view" hidden={view !== "settings"}>
          <SettingsView active={view === "settings"} />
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
