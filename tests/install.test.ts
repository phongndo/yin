// Black-box checks of `patchr install`, `update`, `uninstall` and what a review
// does after an upgrade, in a home folder of their own. PATCHR is the binary.
import { afterEach, beforeEach, expect, test } from "bun:test";
import { existsSync } from "node:fs";
import {
  copyFile,
  lstat,
  mkdir,
  mkdtemp,
  readFile,
  readlink,
  realpath,
  rm,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const built = resolve(process.env.PATCHR ?? "cli/target/release/patchr");
let root: string;
let home: string;
let bin: string;

const file = (path: string) => join(home, path);
const text = (path: string) => readFile(file(path), "utf8");

async function write(path: string, content: string) {
  await mkdir(dirname(file(path)), { recursive: true });
  await writeFile(file(path), content);
}

function run(command: string[], env: Record<string, string> = {}, cwd = home) {
  const done = Bun.spawnSync(command, {
    cwd,
    env: { HOME: home, PATH: process.env.PATH!, PATCH_BROWSER: "none", ...env },
    stdin: "ignore",
  });
  return { code: done.exitCode, out: done.stderr.toString() + done.stdout.toString() };
}

beforeEach(async () => {
  root = await realpath(await mkdtemp(join(tmpdir(), "patch-install-")));
  home = join(root, "home");
  bin = join(home, ".local/bin/patchr");
  for (const dir of [".claude", ".codex", ".pi/agent"]) {
    await mkdir(file(dir), { recursive: true });
  }
});
afterEach(() => rm(root, { recursive: true, force: true }));

test("installs for the harnesses that are here, by the binary's full path", async () => {
  const { code, out } = run([built, "install"]);
  expect(code).toBe(0);
  expect(out).toMatch(/✓ Claude Code +\/patch/);
  expect(out).toMatch(/✓ Codex +\$patch +trust the hook/);
  expect(out).toMatch(/✓ Pi +\/patch/);
  expect(out).toContain("add ~/.local/bin to your PATH");
  expect(out).not.toContain("OpenCode");
  expect((await lstat(bin)).mode & 0o777).toBe(0o755);
  expect(await text(".pi/agent/extensions/patch.ts")).toContain(`const PATCHR = "${bin}";`);
  expect(await text(".claude/skills/patch/hooks/register.ts")).toContain(`const PATCHR = "${bin}";`);
  expect(await text(".claude/skills/patch/skills/patch/SKILL.md")).toContain("in the foreground");
  expect(await text(".codex/hooks.json")).toContain(`'${bin}' hook codex`);
  expect(await text(".agents/skills/patch/SKILL.md")).toContain(`${bin} review`);

  // Again from its own place: nothing to trust, nothing to say about PATH.
  const again = run([bin, "install"], { PATH: `${dirname(bin)}:${process.env.PATH}` });
  expect(again.code).toBe(0);
  expect(again.out).not.toContain("trust the hook");
  expect(again.out).not.toContain("PATH");
});

test("ignores retired harnesses on install and cleans untouched files on uninstall", async () => {
  const hash = (content: string) => new Bun.CryptoHasher("sha256").update(content).digest("hex");
  for (const dir of [".gemini", ".cursor", ".factory"]) {
    await mkdir(file(dir), { recursive: true });
  }
  const installed = run([built, "install"]);
  expect(installed.code).toBe(0);
  for (const name of ["Gemini", "Cursor", "Droid", "Antigravity"]) {
    expect(installed.out).not.toContain(name);
  }
  expect(existsSync(file(".gemini/commands/patch.toml"))).toBe(false);
  expect(existsSync(file(".cursor/commands/patch.md"))).toBe(false);
  expect(existsSync(file(".factory/commands/patch.md"))).toBe(false);

  // Earlier installs left these behind: one recorded untouched, one pre-record untouched, one edited.
  const state = ".local/state/patch/installed.json";
  const record = JSON.parse(await text(state));
  await write(".gemini/commands/patch.toml", "prompt = 'patchr review'");
  record.files[file(".gemini/commands/patch.toml")] = hash("prompt = 'patchr review'");
  await write(".cursor/commands/patch.md", "Run patchr review");
  await write(".factory/commands/patch.md", "my edited patchr droid command");
  record.files[file(".factory/commands/patch.md")] = hash("original patchr command");
  await write(state, JSON.stringify(record));

  // Install leaves them alone; uninstall removes untouched ones and keeps the edited one.
  expect(run([bin, "install"]).code).toBe(0);
  expect(existsSync(file(".gemini/commands/patch.toml"))).toBe(true);
  expect(existsSync(file(".cursor/commands/patch.md"))).toBe(true);

  const removed = run([bin, "uninstall"]);
  expect(removed.code).toBe(0);
  expect(existsSync(file(".gemini/commands/patch.toml"))).toBe(false);
  expect(existsSync(file(".cursor/commands/patch.md"))).toBe(false);
  expect(await text(".factory/commands/patch.md")).toBe("my edited patchr droid command");
  expect(removed.out).toContain("kept     ~/.factory/commands/patch.md");
  expect(JSON.parse(await text(state)).files[file(".factory/commands/patch.md")]).toBe(
    hash("original patchr command"),
  );
  expect(run([built, "uninstall"]).code).toBe(0);
  expect(await text(".factory/commands/patch.md")).toBe("my edited patchr droid command");
});

test("installs and uninstalls Amp, Oh My Pi, and Hermes with native adapters", async () => {
  for (const dir of [".config/amp", ".omp/agent", ".hermes"]) {
    await mkdir(file(dir), { recursive: true });
  }
  const installed = run([built, "install"]);
  expect(installed.code).toBe(0);
  expect(installed.out).toMatch(/✓ Oh My Pi +\/patch/);
  expect(installed.out).toMatch(/✓ Amp +\/patch/);
  expect(installed.out).toMatch(/✓ Hermes +\/patch +run `hermes plugins enable patch`/);
  expect(await text(".config/amp/plugins/patch.ts")).toContain(`const PATCHR = "${bin}";`);
  expect(await text(".omp/agent/extensions/patch.ts")).toContain(`const PATCHR = "${bin}";`);
  expect(await text(".hermes/plugins/patch/plugin.yaml")).toContain("name: patch");
  expect(await text(".hermes/plugins/patch/__init__.py")).toContain(`PATCHR = "${bin}"`);

  // Second install does not repeat the first-time Hermes enable hint.
  const again = run([bin, "install"]);
  expect(again.code).toBe(0);
  expect(again.out).not.toContain("hermes plugins enable patch");

  // Import through the installed path, just as Hermes does.
  if (Bun.which("python3")) {
    const imported = run(["python3", "-c", "import patch"], { PYTHONPATH: file(".hermes/plugins") });
    expect(imported.code).toBe(0);
    expect(existsSync(file(".hermes/plugins/patch/__pycache__"))).toBe(true);
  }
  await write(".hermes/plugins/patch/__pycache__/__init__.cpython-314.opt-1.pyc", "optimized cache");
  expect(run([bin, "uninstall"]).code).toBe(0);
  expect(existsSync(file(".config/amp/plugins/patch.ts"))).toBe(false);
  expect(existsSync(file(".omp/agent/extensions/patch.ts"))).toBe(false);
  expect(existsSync(file(".hermes/plugins/patch"))).toBe(false);
});

test("keeps unrecorded native adapters that call patchr across install and uninstall", async () => {
  const paths = [
    ".config/amp/plugins/patch.ts",
    ".omp/agent/extensions/patch.ts",
    ".hermes/plugins/patch/__init__.py",
  ];
  for (const path of paths) await write(path, "my own patchr adapter");
  expect(run([built, "install"]).code).toBe(0);
  expect(existsSync(file(".hermes/plugins/patch/plugin.yaml"))).toBe(false);
  // Oh My Pi also exports its agent dir to child processes, where Pi shares the path.
  const env = { PI_CODING_AGENT_DIR: file(".omp/agent") };
  expect(run([bin, "install"], env).code).toBe(0);
  expect(run([bin, "uninstall"], env).code).toBe(0);
  for (const path of paths) expect(await text(path)).toBe("my own patchr adapter");
});

test("uninstall keeps unrelated files beside Hermes bytecode", async () => {
  const cache = ".hermes/plugins/patch/__pycache__";
  await write(cache + "/personal.cpython-314.pyc", "user cache");
  await write(cache + "/__init__.notes.pyc", "user file");
  await write(cache + "/__init__.cpython-314.pyc", "generated");
  expect(run([built, "install"]).code).toBe(0);
  expect(run([bin, "uninstall"]).code).toBe(0);
  expect(await text(cache + "/personal.cpython-314.pyc")).toBe("user cache");
  expect(await text(cache + "/__init__.notes.pyc")).toBe("user file");
  expect(existsSync(file(cache + "/__init__.cpython-314.pyc"))).toBe(false);
});

test("Oh My Pi follows its config root and active profile", async () => {
  const root = ".custom-omp";
  for (const agent of ["agent", "profiles/work/agent"])
    await mkdir(file(root + "/" + agent), { recursive: true });
  const env = { PI_CONFIG_DIR: root, OMP_PROFILE: "work", PI_PROFILE: "other" };
  const profile = root + "/profiles/work/agent/extensions/patch.ts";
  expect(run([built, "install"], env).out).toMatch(/✓ Oh My Pi/);
  expect(await text(profile)).toContain(bin);
  expect(existsSync(file(root + "/agent/extensions/patch.ts"))).toBe(false);
  expect(run([bin, "uninstall"], env).code).toBe(0);
  expect(existsSync(file(profile))).toBe(false);
  expect(run([built, "install"], { ...env, OMP_PROFILE: "default" }).out).toMatch(/✓ Oh My Pi/);
  expect(await text(root + "/agent/extensions/patch.ts")).toContain(bin);
});

test("uninstall remembers an edited command that the new adapter replaces", async () => {
  const old = ".pi/agent/prompts/patch.md";
  const state = ".local/state/patch/installed.json";
  expect(run([built, "install"]).code).toBe(0);
  const record = JSON.parse(await text(state));
  record.files[file(old)] = new Bun.CryptoHasher("sha256").update("original").digest("hex");
  await write(state, JSON.stringify(record));
  await write(old, "user-edited patchr prompt");
  for (const binary of [bin, built]) {
    expect(run([binary, "uninstall"]).code).toBe(0);
    expect(await text(old)).toBe("user-edited patchr prompt");
    expect(JSON.parse(await text(state)).files[file(old)]).toBe(record.files[file(old)]);
  }
});

test("--dry-run writes nothing", () => {
  expect(run([built, "install", "--dry-run"]).out).toContain("~/.pi/agent/extensions/patch.ts");
  expect(existsSync(bin)).toBe(false);
  expect(existsSync(file(".local"))).toBe(false);
  expect(existsSync(file(".pi/agent/extensions"))).toBe(false);
});

test("keeps the user's own file, and one harness's failure to itself", async () => {
  await write(".config/opencode/plugins/patch.ts", "mine");
  await write(".pi/agent/extensions", "a file where a folder should be");
  const { code, out } = run([built, "install"]);
  expect(code).toBe(2);
  expect(out).toContain("kept your own ~/.config/opencode/plugins/patch.ts");
  expect(out).toMatch(/✗ Pi /);
  expect(out).toMatch(/✓ Claude Code/);
  expect(await text(".config/opencode/plugins/patch.ts")).toBe("mine");
});

test("says what it works with when no harness is here", async () => {
  await rm(home, { recursive: true });
  await mkdir(home);
  const { code, out } = run([built, "install"]);
  expect(code).toBe(0);
  expect(out).toContain(
    "No agent harness found. Patch works with Claude Code, Codex, Pi, Oh My Pi, OpenCode, Amp, Hermes.",
  );
});

test("uninstall removes everything install wrote", async () => {
  run([built, "install"]);
  expect(run([bin, "uninstall"]).code).toBe(0);
  for (const path of [
    ".local/bin/patchr",
    ".claude/skills/patch",
    ".agents/skills/patch",
    ".local/state/patch/installed.json",
  ]) {
    expect(existsSync(file(path))).toBe(false);
  }
  expect(existsSync(file(".codex/hooks.json"))).toBe(false);
  const left = Array.from(new Bun.Glob("**/*").scanSync({ cwd: home, dot: true, onlyFiles: true }));
  expect(left).toEqual([".local/state/patch/install.lock"]);
});

test("another program called patchr is neither replaced nor removed", async () => {
  await write(".local/bin/patchr", "#!/bin/sh\necho theirs\n");
  const installed = run([built, "install"]);
  expect(installed.code).toBe(2);
  expect(installed.out).toContain("~/.local/bin/patchr is another program");
  expect(existsSync(file(".pi/agent/extensions"))).toBe(false);
  expect(run([built, "uninstall"]).out).toContain("another program");
  expect(await text(".local/bin/patchr")).toContain("theirs");
});

test("edited files and the user's own beside Patch's survive install and uninstall", async () => {
  await write(".claude/skills/patch/hooks/hooks.json", '{"hooks":{}}');
  run([built, "install"]);
  expect(await text(".claude/skills/patch/hooks/hooks.json")).toBe('{"hooks":{}}');
  expect(existsSync(file(".claude/skills/patch/hooks/register.ts"))).toBe(false);

  const pi = ".pi/agent/extensions/patch.ts";
  await write(pi, (await text(pi)) + "// mine, for patchr\n");
  expect(run([bin, "install"]).out).toMatch(/- Pi +kept your own/);
  expect(await text(pi)).toContain("// mine");
  expect(run([bin, "uninstall"]).out).toContain(`kept     ~/${pi}`);
  expect(run([built, "install"]).out).toMatch(/- Pi +kept your own/);
  expect(await text(pi)).toContain("// mine");
  expect(await text(".claude/skills/patch/hooks/hooks.json")).toBe('{"hooks":{}}');
});

test("a failure is never hidden by what worked", async () => {
  await write(".agents/skills", "a file where a folder should be");
  for (const _ of ["first", "again"]) {
    const { code, out } = run([built, "install"]);
    expect(code).toBe(2);
    expect(out).toMatch(/✗ Codex /);
  }
  await rm(file(".agents"), { recursive: true });
  // The record of what was written can't be kept.
  await write("state", "");
  expect(run([built, "install"], { XDG_STATE_HOME: file("state") }).code).toBe(2);
});

test("half an install script runs nothing", async () => {
  const script = await readFile(resolve(import.meta.dir, "../scripts/install.sh"), "utf8");
  const end = script.lastIndexOf("main") + "main".length;
  const env = { PATCH_VERSION: "0.0.0", PATCH_RELEASE_URL: "file:///nowhere" };
  for (const part of [script.slice(0, end), script.trimEnd().slice(0, -1)]) {
    const done = Bun.spawnSync(["sh", "-s", "--", "--dry-run"], {
      env: { HOME: home, PATH: process.env.PATH!, ...env },
      stdin: new TextEncoder().encode(part),
    });
    expect(done.stderr.toString()).not.toContain("could not download");
  }
});

test("the next review after an upgrade refreshes untouched files only", async () => {
  const hash = (content: string) => new Bun.CryptoHasher("sha256").update(content).digest("hex");
  run([built, "install"]);
  const [pi, codexSkill, oldClaudeSkill] = [
    ".pi/agent/extensions/patch.ts",
    ".agents/skills/patch/SKILL.md",
    ".claude/skills/patch/SKILL.md",
  ];
  const current = await text(pi);
  // What an older version would have left: its files, and its record of them.
  const state = ".local/state/patch/installed.json";
  const record = JSON.parse(await text(state));
  await write(pi, "// patchr, older");
  record.files[file(pi)] = hash("// patchr, older");
  await write(oldClaudeSkill, "old patchr skill");
  record.files[file(oldClaudeSkill)] = hash("old patchr skill");
  await write(state, JSON.stringify(record));
  await write(codexSkill, "# patchr, edited");

  const repo = join(root, "repo");
  await mkdir(repo);
  Bun.spawnSync(["git", "init", "-q"], { cwd: repo });
  const review = async (command: string) => {
    const child = Bun.spawn([command, "review", "--no-open", "--local"], {
      cwd: repo,
      env: { HOME: home, PATH: process.env.PATH!, PATCH_BROWSER: "none" },
      stderr: "pipe",
    });
    const reader = child.stderr.getReader();
    let said = "";
    while (!said.includes("Patch is open at")) {
      const { value, done } = await reader.read();
      if (done) throw new Error(`patchr exited early: ${said}`);
      said += new TextDecoder().decode(value);
    }
    child.kill();
    await child.exited;
  };
  // A build that isn't the installed one leaves the installed files alone.
  await review(built);
  expect(await text(pi)).toBe("// patchr, older");
  expect(existsSync(file(oldClaudeSkill))).toBe(true);
  await review(bin);
  expect(await text(pi)).toBe(current);
  expect(existsSync(file(oldClaudeSkill))).toBe(false);
  expect(await text(codexSkill)).toBe("# patchr, edited");
});

test("update runs the install script, or the manager that owns the binary", async () => {
  run([built, "install"]);
  const script = join(root, "install.sh");
  await writeFile(script, "echo from-the-script\n");
  const url = { PATCH_INSTALL_SCRIPT: `file://${script}` };
  expect(run([bin, "update"], url).out).toContain("from-the-script");
  expect(run([bin, "update"], { PATCH_INSTALL_SCRIPT: "file:///nowhere" }).code).toBe(2);

  // mise's folders, with an upgrade that moves its `global` link to a newer file.
  const tool = join(root, "mise/installs/github-phongndo-patch");
  for (const version of ["0.1.0", "0.2.0"]) {
    await mkdir(join(tool, version), { recursive: true });
    await copyFile(built, join(tool, version, "patchr"));
  }
  const point = (link: string, version: string) =>
    Bun.spawnSync(["ln", "-sfn", `./${version}`, join(tool, link)]);
  point("latest", "0.2.0");
  point("global", "0.1.0");
  const tools = join(root, "tools");
  await mkdir(tools);
  const upgrade = `#!/bin/sh
case "$1" in
  upgrade) echo "mise ran: $* in $PWD"; echo 0.2.0 > "${root}/selected"; [ ! -e "${tool}/global" ] || ln -sfn ./0.2.0 "${tool}/global" ;;
  which) echo "${tool}/$(cat "${root}/selected")/patchr" ;;
esac
`;
  await writeFile(join(tools, "mise"), upgrade, { mode: 0o755 });
  const env = { ...url, PATH: `${tools}:${process.env.PATH}` };

  run([join(tool, "0.1.0/patchr"), "install"]);
  expect(await readlink(bin)).toBe(join(tool, "global/patchr"));
  const linked = run([bin, "update"], env, root);
  expect(linked.out).toContain(`mise ran: upgrade --global github:phongndo/patch in ${home}`);
  expect(linked.out).toContain("Installed Patch");
  expect(linked.code).toBe(0);
  expect(await realpath(bin)).toBe(join(tool, "0.2.0/patchr"));

  // A mise without `global`: a copy of what it selects, which stays mise's to update.
  await rm(join(tool, "global"));
  run([join(tool, "0.1.0/patchr"), "install"]);
  expect((await lstat(bin)).isSymbolicLink()).toBe(false);
  const copied = run([bin, "update"], env, root);
  expect(copied.out).toContain(`mise ran: upgrade github:phongndo/patch in ${home}`);
  expect(copied.out).not.toContain("from-the-script");
  expect(copied.code).toBe(0);
  expect(JSON.parse(await text(".local/state/patch/installed.json")).copied_from).toBe(
    join(tool, "0.2.0/patchr"),
  );
});
