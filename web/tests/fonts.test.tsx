import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { expect, test, vi } from "vitest";

test("a font preset is not installed when it measures as its fallback does", async () => {
  vi.stubGlobal("fetch", async () => new Response("{}"));
  // A canvas that draws only "Here Mono" in its own width; any other family falls back.
  const context = {
    font: "",
    measureText(text: string) {
      return { width: text.length * (this.font.includes('"Here Mono"') ? 11 : 10) };
    },
  };
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(context as never);
  const { fontInstalled } = await import("../settings.ts");
  expect(fontInstalled('"Here Mono", ui-monospace, monospace')).toBe(true);
  expect(fontInstalled('"Gone Mono", ui-monospace, monospace')).toBe(false);
  // A generic family is always there.
  expect(fontInstalled("ui-monospace, monospace")).toBe(true);
});

test("the page's common fonts are cut from the fonts the package has, and leave out none of their characters", async () => {
  const web = join(import.meta.dirname, "..");
  const styles = await readFile(join(web, "fonts/fonts.css"), "utf8");
  const cut = [...styles.matchAll(/^\/\* (\S+\.woff2) ([0-9a-f]{64}) \*\/$/gm)];
  expect(cut).toHaveLength(2);
  for (const [, path, digest] of cut) {
    const font = await readFile(join(web, "../node_modules/geist/dist/fonts", path!));
    // Where this fails the package has new fonts: run scripts/fonts.py.
    expect(createHash("sha256").update(font).digest("hex"), path).toBe(digest);
  }
  // No character is in both faces of a family, where which one draws it would be up to their order.
  const faces = [...styles.matchAll(/font-family: "([^"]+)"[^}]*unicode-range:\s+([^;]+);/g)].map(
    ([, family, ranges]) => ({
      family,
      ranges: ranges!.split(/,\s+/).map((range) =>
        range
          .slice(2)
          .split("-")
          .map((code) => parseInt(code, 16)),
      ),
    }),
  );
  for (const family of ["Geist", "Geist Mono"]) {
    const all = faces.filter((face) => face.family === family).flatMap((face) => face.ranges);
    const seen = all.map(([from, to = from]) => [from!, to!] as const).sort((a, b) => a[0] - b[0]);
    expect(faces.filter((face) => face.family === family)).toHaveLength(2);
    for (let i = 1; i < seen.length; i++) expect(seen[i]![0]).toBeGreaterThan(seen[i - 1]![1]);
  }
});
