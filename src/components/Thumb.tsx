import { useState } from "react";
import { convertFileSrc } from "@tauri-apps/api/core";

import type { World } from "../types";

export function Thumb({ world, large = false, fill = false }: { world: World; large?: boolean; fill?: boolean }) {
  const [failed, setFailed] = useState(false);
  const className = fill ? "thumb fill" : large ? "thumb large" : "thumb";
  if (!world.thumbnailPath || failed) {
    const letter = (world.name || world.id || "?").slice(0, 1).toUpperCase();
    return <div className={`${className} placeholder`}>{letter}</div>;
  }
  return (
    <img
      className={className}
      alt=""
      src={convertFileSrc(world.thumbnailPath)}
      onError={() => setFailed(true)}
    />
  );
}
