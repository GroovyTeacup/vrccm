import { useEffect, useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";

import { worldThumbSource } from "../thumbSource";

export function Thumb({
  world,
  large = false,
  fill = false,
  onLocalError,
}: {
  world: {
    id: string;
    name: string;
    thumbnailPath: string | null;
    thumbnailImageUrl?: string;
    lastRefreshedAt?: string | null;
  };
  large?: boolean;
  fill?: boolean;
  onLocalError?: () => void;
}) {
  const [failedLocal, setFailedLocal] = useState<string | null>(null);
  const [failedRemote, setFailedRemote] = useState<string | null>(null);
  const className = fill ? "thumb fill" : large ? "thumb large" : "thumb";
  const local = world.thumbnailPath ? convertFileSrc(world.thumbnailPath) : "";
  const remote = world.thumbnailImageUrl?.startsWith("https://") ? world.thumbnailImageUrl : "";
  const src = worldThumbSource(local, remote, failedLocal, failedRemote);

  // A refresh can repair the file without changing its path. Ordinary card
  // rerenders must not re-arm a pair of broken sources.
  useEffect(() => {
    setFailedLocal(null);
    setFailedRemote(null);
  }, [world.id, world.lastRefreshedAt, local, remote]);

  const exhausted = !src && !!(local || remote);
  useEffect(() => {
    if (!exhausted) return;
    function retry() {
      setFailedLocal(null);
      setFailedRemote(null);
    }
    window.addEventListener("online", retry);
    return () => window.removeEventListener("online", retry);
  }, [exhausted]);

  if (!src) {
    const letter = (world.name || world.id || "?").slice(0, 1).toUpperCase();
    return <div className={`${className} placeholder`}>{letter}</div>;
  }
  return (
    <img
      key={src}
      className={className}
      alt=""
      src={src}
      onError={() => {
        if (src === local) {
          setFailedLocal(local);
          onLocalError?.();
        } else {
          setFailedRemote(src);
        }
      }}
    />
  );
}
