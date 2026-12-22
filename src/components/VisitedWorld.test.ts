import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";

import { instanceLaunchUrl } from "../format";
import { VisitedWorld } from "./VisitedWorld";

const id = "wrld_00000000-0000-4000-8000-00000000000a";

function renderVisit(worldId: string, gallery: boolean) {
  return renderToStaticMarkup(createElement(VisitedWorld, {
    visit: {
      worldId, worldName: "Fixture", lastAt: "", count: 1, inLibrary: false,
      thumbnailPath: null, thumbnailImageUrl: null, totalMs: 0, photoCount: 0,
    },
    gallery, style: {}, selected: false, adding: false,
    onSelect() {}, onOpenInGame() {}, onAdd() {},
  }));
}

it.each([false, true])("offers inline launch only for exact stored world IDs (gallery: %s)", (gallery) => {
  const launch = gallery ? 'aria-label="Open Fixture in-game"' : "Open In-Game";
  expect(renderVisit(id, gallery)).toContain(launch);
  for (const invalid of [
    "wrld_a", `${id}&attach=0`, `${id}:42`, ` ${id}`, `${id}\n`, `https://vrchat.com/home/world/${id}`,
    id.replace("a", "A"), id.replace("a", "g"), id.replace("00-00", "0-000"),
  ]) {
    const row = renderVisit(invalid, gallery);
    expect(row).toContain("Fixture");
    expect(row).not.toContain(launch);
  }
});

it("keeps a valid visit's launch intent public without a user ID", () => {
  const intent = new URL(instanceLaunchUrl(id, ""));
  expect(intent.protocol).toBe("vrchat:");
  expect(intent.hostname).toBe("launch");
  expect(intent.searchParams.get("id")).toMatch(new RegExp(`^${id}:\\d{5}~region\\(us\\)$`));
  expect(intent.searchParams.get("attach")).toBe("1");
});
