import solid from "@solidjs/vite-plugin";
import { readdirSync } from "node:fs";
import { readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { brotliCompress, constants, gzip } from "node:zlib";
import { defineConfig, type Plugin } from "vite";

/**
 * Writes a Brotli and a gzip copy beside every asset worth compressing, so the
 * CLI embeds them and never compresses the page while it is waiting for it.
 * index.html is left alone: the CLI writes the settings into it. The development
 * loop (scripts/dev.ts, YIN_DEV) serves the page from disk and skips this.
 */
function precompressed(): Plugin {
  let outDir = "";
  const brotli = promisify(brotliCompress);
  const gzipped = promisify(gzip);
  return {
    name: "yin:precompressed",
    apply: () => !process.env.YIN_DEV,
    configResolved: (config) => void (outDir = resolve(config.root, config.build.outDir)),
    async closeBundle() {
      const files = readdirSync(outDir, { recursive: true, withFileTypes: true })
        .filter((entry) => entry.isFile() && /\.(js|css|svg|json|wasm)$/.test(entry.name))
        .map((entry) => join(entry.parentPath, entry.name));
      await Promise.all(
        files.map(async (path) => {
          const bytes = await readFile(path);
          if (bytes.length <= 1024) return;
          const params = {
            [constants.BROTLI_PARAM_QUALITY]: 11,
            [constants.BROTLI_PARAM_SIZE_HINT]: bytes.length,
          };
          await Promise.all([
            gzipped(bytes, { level: 9 }).then((packed) => writeFile(`${path}.gz`, packed)),
            brotli(bytes, { params }).then((packed) => writeFile(`${path}.br`, packed)),
          ]);
        }),
      );
    },
  };
}

/**
 * Pierre Diffs can highlight with Shiki or with Pierre Highlights. Yin uses
 * Highlights, so Shiki's lazily loaded grammars and engines (about 250 chunks,
 * twice over for the page and the workers) are swapped for an empty module. So
 * are, in a worker, Shiki itself and the catalogs of themes: the page sends a
 * worker its themes, and Pierre Diffs refuses to look for one there.
 */
function withoutUnused(where: "page" | "worker"): Plugin {
  const stubbed = new Set(["shiki/langs", "shiki/wasm", "shiki/engine/oniguruma", "shiki/engine/javascript"]);
  if (where === "worker")
    for (const name of ["shiki/core", "@pierre/highlights/themes/loader", "@pierre/theming/themes"])
      stubbed.add(name);
  const id = "\0yin:unused";
  const unavailable = `() => { throw new Error("Yin highlights with Pierre Highlights; Shiki is not bundled."); }`;
  return {
    name: "yin:without-unused",
    enforce: "pre",
    resolveId: (source) => (stubbed.has(source) ? id : undefined),
    load: (source) =>
      source === id
        ? `export const bundledLanguages = {};
export const themes = {};
export const createOnigurumaEngine = ${unavailable};
export const createJavaScriptRegexEngine = ${unavailable};
export const createHighlighterCore = ${unavailable};
export const createCssVariablesTheme = ${unavailable};
export default {};`
        : undefined,
  };
}

/**
 * Highlights is WebAssembly, which its package holds as base64 in a script: a third more to
 * download, and once for the page and again for its workers, whose bundles differ. Both load the
 * same file here, which the browser compiles as it arrives. A worker asks for it as it starts, not
 * once it has the rest, and colors nothing before; the page draws plain text without it, and loads
 * it to color an excerpt.
 */
function highlightsAsWasm(where: "page" | "worker"): Plugin {
  const load = `import wasm from "./highlights.wasm.mjs";`;
  const init = `initLazy(() => new WebAssembly.Module(wasmBytes(wasm)), () => WebAssembly.compile(wasmBytes(wasm)));`;
  const starts = `registerWorkerHandlers();`;
  const engine = "yin:highlights-engine";
  const file = resolve(import.meta.dirname, "node_modules/@pierre/highlights/dist/highlights.wasm");
  const worker = where === "worker";
  return {
    name: "yin:highlights-as-wasm",
    apply: "build",
    enforce: "pre",
    resolveId: (source) => (source === engine ? `\0${engine}` : undefined),
    load: (id) =>
      id === `\0${engine}`
        ? // Whoever waits for it hears that it failed.
          `import wasm from ${JSON.stringify(`${file}?url`)};
const compiled = WebAssembly.compileStreaming(fetch(wasm));
compiled.catch(() => {});
export default compiled;`
        : undefined,
    transform: {
      filter: { id: /@pierre\/(highlights\/dist\/index|diffs\/dist\/worker\/worker)\.js/ },
      handler(code, id) {
        if (id.includes("/worker/")) {
          if (!worker) return;
          if (!code.includes(starts)) this.error("The worker of @pierre/diffs starts another way now.");
          return `import "${engine}";\n${code}`;
        }
        if (!code.includes(load) || !code.includes(init))
          this.error("@pierre/highlights loads its WebAssembly another way now: see highlightsAsWasm.");
        return worker
          ? `${code.replace(load, `import engine from "${engine}";`).replace(init, "initLazy(undefined, () => engine);")}
await loadEngine();`
          : code
              .replace(load, `import wasm from "./highlights.wasm?url";`)
              .replace(init, `initLazy(undefined, () => WebAssembly.compileStreaming(fetch(wasm)));`);
      },
    },
  };
}

/**
 * What the page starts with, as a few files of a like size that arrive side by side: a connection
 * starts slowly, so one large file takes longer than its parts. With the bundler's own, the styles
 * and the review they are six requests, as many as a browser sends at once: one more would hold
 * the review back. A package imports only what is in its own file or in one above it.
 */
const startup = [
  { name: "solid", test: /node_modules\/(@solidjs|solid-js|@ui-sdk|@tanstack)\// },
  { name: "diffs", test: /node_modules\/(?!(@pierre\/trees|preact)\/)/ },
  { name: "yin" },
].map((group, at) => ({ ...group, tags: ["$initial" as const], priority: 3 - at }));

/**
 * A browser compiles a function when it is first called, on the thread that draws: for the page's
 * first file drawn, two thousand of them. Chrome takes this line, the first of a script, to have
 * them compiled as the script downloads, on another thread; to others it is a comment.
 */
function compiledAhead(): Plugin {
  const line = "//# allFunctionsCalledOnLoad\n";
  const starts = (file: { name: string; isEntry: boolean }) =>
    file.isEntry || startup.some(({ name }) => name === file.name);
  return {
    name: "yin:compiled-ahead",
    apply: "build",
    generateBundle: {
      // After Vite's own, which puts the files a script may load on its first line.
      order: "post",
      handler(_, bundle) {
        for (const file of Object.values(bundle))
          if (file.type === "chunk" && starts(file)) file.code = line + file.code;
      },
    },
    writeBundle(_, bundle) {
      for (const file of Object.values(bundle))
        if (file.type === "chunk" && starts(file) && !file.code.startsWith(line))
          this.error(`${file.fileName} no longer starts with what has it compiled ahead.`);
    },
  };
}

export default defineConfig({
  root: "web",
  plugins: [withoutUnused("page"), highlightsAsWasm("page"), solid(), compiledAhead(), precompressed()],
  optimizeDeps: { exclude: ["@ui-sdk/core"] },
  worker: {
    format: "es",
    plugins: () => [withoutUnused("worker"), highlightsAsWasm("worker")],
    // A worker has nothing to preload its files with: one that imports another that imports a third
    // is a round trip for each. In one file, what it loads later is still only run then.
    rolldownOptions: { output: { codeSplitting: false } },
  },
  build: {
    outDir: "dist",
    emptyOutDir: true,
    target: "es2023",
    reportCompressedSize: false,
    // Hashed names let the server cache every asset forever.
    assetsDir: "a",
    // A theme's file is named after it, and a space would reach the server as %20.
    rolldownOptions: {
      output: {
        chunkFileNames: ({ name }) => `a/${name.replace(/\s+/g, "-")}-[hash].js`,
        codeSplitting: { groups: startup },
      },
    },
  },
});
