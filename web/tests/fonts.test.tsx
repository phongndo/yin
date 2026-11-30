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
