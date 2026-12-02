import { useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";

export function Thumb({
  world,
  large = false,
  fill = false,
}: {
  world: { id: string; name: string; thumbnailPath: string | null; thumbnailImageUrl?: string };
  large?: boolean;
  fill?: boolean;
}) {
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const className = fill ? "thumb fill" : large ? "thumb large" : "thumb";
  const remote = world.thumbnailImageUrl?.startsWith("https://") ? world.thumbnailImageUrl : "";
  const src = world.thumbnailPath ? convertFileSrc(world.thumbnailPath) : remote;
  if (!src || failedSrc === src) {
    const letter = (world.name || world.id || "?").slice(0, 1).toUpperCase();
    return <div className={`${className} placeholder`}>{letter}</div>;
  }
  return <img className={className} alt="" src={src} onError={() => setFailedSrc(src)} />;
}
