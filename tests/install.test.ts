// Black-box checks of `yin install`, `update`, `uninstall` and what a review
// does after an upgrade, in a home folder of their own. YIN is the binary.
import { afterEach, beforeEach, expect, test } from "bun:test";
import { existsSync } from "node:fs";
import {
  chmod,
  copyFile,
  lstat,
  mkdir,
  mkdtemp,
  readFile,
  readlink,
  realpath,
  rm,
  symlink,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";

const built = resolve(process.env.YIN ?? "cli/target/release/yin");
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
    env: {
      HOME: home,
      PATH: process.env.PATH!,
      YIN_BROWSER: "none",
      YIN_LATEST_URL: "file:///nowhere",
      ...env,
    },
    stdin: "ignore",
  });
  return { code: done.exitCode, out: done.stderr.toString() + done.stdout.toString() };
}

beforeEach(async () => {
  root = await realpath(await mkdtemp(join(tmpdir(), "yin-install-")));
  home = join(root, "home");
  bin = join(home, ".local/bin/yin");
  for (const dir of [".claude", ".codex", ".pi/agent"]) {
    await mkdir(file(dir), { recursive: true });
  }
});
afterEach(() => rm(root, { recursive: true, force: true }));

test("installs for the harnesses that are here, by the binary's full path", async () => {
  const { code, out } = run([built, "install"]);
  expect(code).toBe(0);
  expect(out).toMatch(/✓ Claude Code +\/yin/);
  expect(out).toMatch(/✓ Codex +\$yin +trust the hook/);
  expect(out).toMatch(/✓ Pi +\/yin/);
  expect(out).toContain("add ~/.local/bin to your PATH");
  expect(out).not.toContain("OpenCode");
  expect((await lstat(bin)).mode & 0o777).toBe(0o755);
  expect(await text(".pi/agent/extensions/yin.ts")).toContain(`const YIN = "${bin}";`);
  expect(await text(".claude/skills/yin/hooks/register.ts")).toContain(`const YIN = "${bin}";`);
  expect(await text(".codex/hooks.json")).toContain(`'${bin}' hook codex`);
  // Every harness's command opens the review itself. Only Codex lists it as a skill, which its
  // hook answers, and which the model may not take up by itself.
  const skills = Array.from(new Bun.Glob("**/SKILL.md").scanSync({ cwd: home, dot: true }));
  expect(skills).toEqual([".agents/skills/yin/SKILL.md"]);
  expect(await text(".agents/skills/yin/SKILL.md")).toContain("do not run Yin yourself");
  expect(await text(".agents/skills/yin/agents/openai.yaml")).toContain("allow_implicit_invocation: false");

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
  expect(existsSync(file(".gemini/commands/yin.toml"))).toBe(false);
  expect(existsSync(file(".cursor/commands/yin.md"))).toBe(false);
  expect(existsSync(file(".factory/commands/yin.md"))).toBe(false);

  // Earlier installs left these behind: one recorded untouched, one edited; and one Yin has no
  // record of, which every release kept for what it wrote, so it is the user's.
  const state = ".local/state/yin/installed.json";
  const record = JSON.parse(await text(state));
  await write(".gemini/commands/yin.toml", "prompt = 'yin review'");
  record.files[file(".gemini/commands/yin.toml")] = hash("prompt = 'yin review'");
  await write(".cursor/commands/yin.md", "Run yin review");
  await write(".factory/commands/yin.md", "my edited yin droid command");
  record.files[file(".factory/commands/yin.md")] = hash("original yin command");
  await write(state, JSON.stringify(record));

  // Install leaves them alone; uninstall removes untouched ones and keeps the edited one.
  expect(run([bin, "install"]).code).toBe(0);
  expect(existsSync(file(".gemini/commands/yin.toml"))).toBe(true);
  expect(existsSync(file(".cursor/commands/yin.md"))).toBe(true);

  const removed = run([bin, "uninstall"]);
  expect(removed.code).toBe(0);
  expect(existsSync(file(".gemini/commands/yin.toml"))).toBe(false);
  expect(await text(".cursor/commands/yin.md")).toBe("Run yin review");
  expect(await text(".factory/commands/yin.md")).toBe("my edited yin droid command");
  expect(removed.out).toContain("kept     ~/.factory/commands/yin.md");
  expect(JSON.parse(await text(state)).files[file(".factory/commands/yin.md")]).toBe(
    hash("original yin command"),
  );
  expect(run([built, "uninstall"]).code).toBe(0);
  expect(await text(".factory/commands/yin.md")).toBe("my edited yin droid command");
});

test("installs and uninstalls Amp, Oh My Pi, and Hermes with native adapters", async () => {
  for (const dir of [".config/amp", ".omp/agent", ".hermes"]) {
    await mkdir(file(dir), { recursive: true });
  }
  const installed = run([built, "install"]);
  expect(installed.code).toBe(0);
  expect(installed.out).toMatch(/✓ Oh My Pi +\/yin/);
  expect(installed.out).toMatch(/✓ Amp +\/yin/);
  expect(installed.out).toMatch(/✓ Hermes +\/yin +run `hermes plugins enable yin`/);
  expect(await text(".config/amp/plugins/yin.ts")).toContain(`const YIN = "${bin}";`);
  expect(await text(".omp/agent/extensions/yin.ts")).toContain(`const YIN = "${bin}";`);
  expect(await text(".hermes/plugins/yin/plugin.yaml")).toContain("name: yin");
  expect(await text(".hermes/plugins/yin/__init__.py")).toContain(`YIN = "${bin}"`);

  // Second install does not repeat the first-time Hermes enable hint.
  const again = run([bin, "install"]);
  expect(again.code).toBe(0);
  expect(again.out).not.toContain("hermes plugins enable yin");

  // Import through the installed path, just as Hermes does.
  if (Bun.which("python3")) {
    const imported = run(["python3", "-c", "import yin"], { PYTHONPATH: file(".hermes/plugins") });
    expect(imported.code).toBe(0);
    expect(existsSync(file(".hermes/plugins/yin/__pycache__"))).toBe(true);
  }
  await write(".hermes/plugins/yin/__pycache__/__init__.cpython-314.opt-1.pyc", "optimized cache");
  expect(run([bin, "uninstall"]).code).toBe(0);
  expect(existsSync(file(".config/amp/plugins/yin.ts"))).toBe(false);
  expect(existsSync(file(".omp/agent/extensions/yin.ts"))).toBe(false);
  expect(existsSync(file(".hermes/plugins/yin"))).toBe(false);
});

test("keeps unrecorded native adapters that call yin across install and uninstall", async () => {
  const paths = [
    ".config/amp/plugins/yin.ts",
    ".omp/agent/extensions/yin.ts",
    ".hermes/plugins/yin/__init__.py",
  ];
  for (const path of paths) await write(path, "my own yin adapter");
  expect(run([built, "install"]).code).toBe(0);
  expect(existsSync(file(".hermes/plugins/yin/plugin.yaml"))).toBe(false);
  // Oh My Pi also exports its agent dir to child processes, where Pi shares the path.
  const env = { PI_CODING_AGENT_DIR: file(".omp/agent") };
  expect(run([bin, "install"], env).code).toBe(0);
  expect(run([bin, "uninstall"], env).code).toBe(0);
  for (const path of paths) expect(await text(path)).toBe("my own yin adapter");
});

test("uninstall keeps unrelated files beside Hermes bytecode", async () => {
  const cache = ".hermes/plugins/yin/__pycache__";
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
  const profile = root + "/profiles/work/agent/extensions/yin.ts";
  expect(run([built, "install"], env).out).toMatch(/✓ Oh My Pi/);
  expect(await text(profile)).toContain(bin);
  expect(existsSync(file(root + "/agent/extensions/yin.ts"))).toBe(false);
  expect(run([bin, "uninstall"], env).code).toBe(0);
  expect(existsSync(file(profile))).toBe(false);
  expect(run([built, "install"], { ...env, OMP_PROFILE: "default" }).out).toMatch(/✓ Oh My Pi/);
  expect(await text(root + "/agent/extensions/yin.ts")).toContain(bin);
});

test("uninstall remembers an edited command that the new adapter replaces", async () => {
  const old = ".pi/agent/prompts/yin.md";
  const state = ".local/state/yin/installed.json";
  expect(run([built, "install"]).code).toBe(0);
  const record = JSON.parse(await text(state));
  record.files[file(old)] = new Bun.CryptoHasher("sha256").update("original").digest("hex");
  await write(state, JSON.stringify(record));
  await write(old, "user-edited yin prompt");
  for (const binary of [bin, built]) {
    expect(run([binary, "uninstall"]).code).toBe(0);
    expect(await text(old)).toBe("user-edited yin prompt");
    expect(JSON.parse(await text(state)).files[file(old)]).toBe(record.files[file(old)]);
  }
});

test("harnesses left out stay out on the next install, until named", async () => {
  const only = run([built, "install", "--only", "claude"]);
  expect(only.code).toBe(0);
  expect(only.out).toMatch(/✓ Claude Code +\/yin/);
  expect(only.out).toMatch(/- Codex +left out/);
  expect(existsSync(file(".pi/agent/extensions/yin.ts"))).toBe(false);
  expect(existsSync(file(".codex/hooks.json"))).toBe(false);

  // What `yin update` runs: the last choice, without asking.
  const again = run([bin, "install", "--yes"]);
  expect(again.out).toMatch(/- Pi +left out/);
  expect(existsSync(file(".pi/agent/extensions/yin.ts"))).toBe(false);
  expect(run([bin, "status"]).out).toMatch(/- Pi +left out; add it with: yin install --with pi/);

  expect(run([bin, "install", "--with", "pi,codex"]).out).toMatch(/✓ Pi +\/yin/);
  expect(existsSync(file(".pi/agent/extensions/yin.ts"))).toBe(true);
  expect(await text(".codex/hooks.json")).toContain("hook codex");

  // Leaving one out removes what Yin wrote for it, hook and all.
  const without = run([bin, "install", "--without", "Codex"]);
  expect(without.out).toMatch(/- Codex +left out; removed/);
  expect(existsSync(file(".agents/skills/yin"))).toBe(false);
  expect(existsSync(file(".codex/hooks.json"))).toBe(false);

  const none = run([bin, "install", "--none"]);
  expect(none.code).toBe(0);
  expect(none.out).toContain("No agent has Yin. Run yin in a repository");
  expect(existsSync(bin)).toBe(true);
  expect(run([bin, "install", "--all"]).out).toMatch(/✓ Codex/);
  expect(JSON.parse(await text(".local/state/yin/installed.json")).declined).toBeUndefined();
});

test("leaving a harness out removes Yin's files even when the record is lost", async () => {
  run([built, "install"]);
  await rm(file(".local/state/yin/installed.json"));
  await write(".claude/skills/yin/SKILL.md", "# mine, about yin");
  const done = run([bin, "install", "--without", "pi,claude"]);
  expect(done.out).toMatch(/- Pi +left out; removed/);
  expect(existsSync(file(".pi/agent/extensions/yin.ts"))).toBe(false);
  // Not Yin's to remove: an old path that never was in a record.
  expect(await text(".claude/skills/yin/SKILL.md")).toBe("# mine, about yin");
});

test("a damaged record stops install and uninstall rather than being saved over", async () => {
  run([built, "install"]);
  const state = ".local/state/yin/installed.json";
  await write(state, "{ not json");
  for (const command of ["install", "uninstall"]) {
    const done = run([bin, command]);
    expect(done.code).toBe(2);
    expect(done.out).toContain("installed.json is damaged");
  }
  expect(await text(state)).toBe("{ not json");
  // Nothing of Yin's was taken for the user's or removed meanwhile.
  expect(existsSync(file(".pi/agent/extensions/yin.ts"))).toBe(true);
});

// Root removes from any folder, so the failure this needs can't be made.
test.skipIf(process.getuid?.() === 0)(
  "uninstall keeps the binary while anything of Yin's is left, so it can run again",
  async () => {
    run([built, "install", "--without", "codex"]);
    const folder = file(".pi/agent/extensions");
    await chmod(folder, 0o500);
    try {
      const stuck = run([bin, "uninstall"]);
      expect(stuck.code).toBe(2);
      expect(stuck.out).toContain("run yin uninstall again");
      expect(existsSync(bin)).toBe(true);
      expect(existsSync(file(".claude/skills/yin"))).toBe(false);
      // What is left out stays out when install runs again, and the copy keeps where it came from.
      const record = JSON.parse(await text(".local/state/yin/installed.json"));
      expect(record.declined).toEqual(["codex"]);
      expect(record.copied_from).toBe(await realpath(built));
    } finally {
      await chmod(folder, 0o755);
    }
    expect(run([bin, "uninstall"]).code).toBe(0);
    expect(existsSync(bin)).toBe(false);
    expect(existsSync(file(".pi/agent/extensions/yin.ts"))).toBe(false);
  },
);

test("without an absolute HOME, nothing is set up where yin happens to run", async () => {
  // Nor is a binary looked for there to update, or to ask the version of.
  for (const args of [["install", "--yes"], ["uninstall"], ["update", "--check"]]) {
    const done = run([built, ...args], { HOME: "relative" }, root);
    expect(done.code).toBe(2);
    expect(done.out).toContain("HOME is not set to an absolute path");
  }
  expect(existsSync(join(root, "relative"))).toBe(false);
});

test("update says when Yin is current, and fetches nothing then", async () => {
  run([built, "install"]);
  const script = join(root, "install.sh");
  await writeFile(script, "echo from-the-script $*\n");
  const tag = async (version: string) => {
    const page = join(root, "releases/tag", `v${version}`);
    await mkdir(dirname(page), { recursive: true });
    await writeFile(page, "");
    return { YIN_INSTALL_SCRIPT: `file://${script}`, YIN_LATEST_URL: `file://${page}` };
  };
  const version = run([built, "--version"]).out.trim();
  const current = run([bin, "update"], await tag(version));
  expect(current.code).toBe(0);
  expect(current.out).toContain(`Yin ${version}, which you have, is the latest.`);
  expect(current.out).not.toContain("from-the-script");

  const newer = await tag("99.0.0");
  const check = run([bin, "update", "--check"], newer);
  expect(check.out).toContain(`Yin 99.0.0 is out; you have ${version}.`);
  expect(check.out).not.toContain("from-the-script");
  expect(run([bin, "update"], newer).out).toContain("from-the-script --yes");

  // The installed Yin is what is compared, not the one running, as under npx.
  await writeFile(bin, "#!/bin/sh\necho 0.0.1\n", { mode: 0o755 });
  const old = run([built, "update"], await tag(version));
  expect(old.out).toContain(`Yin ${version} is out; you have 0.0.1.`);
  expect(old.out).toContain("from-the-script --yes");
});

test("leaving a harness out never takes a file that is only like Yin's", async () => {
  // The user's own skill, on a machine with no record: it names yin, but Yin did not write it.
  await write(".agents/skills/yin/SKILL.md", "---\nname: yin\n---\nmine");
  const done = run([built, "install", "--without", "codex"]);
  expect(done.code).toBe(0);
  expect(await text(".agents/skills/yin/SKILL.md")).toContain("mine");
});

test("a harness left out whose folder is gone loses Yin's files too", async () => {
  run([built, "install"]);
  // An older version's Codex skill, outside Codex's folder.
  const skill = ".agents/skills/yin/SKILL.md";
  const state = ".local/state/yin/installed.json";
  const record = JSON.parse(await text(state));
  await write(skill, "old yin skill");
  record.files[file(skill)] = new Bun.CryptoHasher("sha256").update("old yin skill").digest("hex");
  await write(state, JSON.stringify(record));
  await rm(file(".codex"), { recursive: true });
  const done = run([bin, "install", "--without", "codex"]);
  expect(done.out).toMatch(/- Codex +left out; removed/);
  expect(existsSync(file(".agents/skills/yin"))).toBe(false);
  expect(run([bin, "status"]).out).not.toMatch(/✓ Codex/);
});

test("Oh My Pi in Pi's folder is no harness of its own", () => {
  const env = { PI_CODING_AGENT_DIR: file(".omp/agent") };
  expect(run([built, "install", "--without", "omp"], env).code).toBe(0);
  const only = run([built, "install", "--only", "omp"], env);
  expect(only.code).toBe(2);
  expect(only.out).toContain("Oh My Pi has no folder of its own here");
});

test("says no agent has Yin only when none was chosen", async () => {
  await write(".claude/skills/yin/hooks/hooks.json", '{"hooks":{}}');
  const done = run([built, "install", "--only", "claude"]);
  expect(done.out).toMatch(/- Claude Code +kept your own/);
  expect(done.out).not.toContain("No agent has Yin");
});

test("each command takes only its own arguments, and says so", () => {
  for (const command of [
    ["install", "--bogus"],
    ["install", "--only", "nope"],
    ["install", "--all", "--only", "pi"],
    ["install", "--with", "pi", "--without", "pi"],
    ["install", "--dry-run=false"],
    ["install", "--all=no"],
    ["install", "--none", "--only", "claude"],
    ["uninstall", "--dry-run"],
    ["update", "--now"],
    ["status", "x"],
  ]) {
    const done = run([built, ...command]);
    expect(done.code).toBe(2);
    expect(done.out).toMatch(/^yin: /);
  }
  expect(existsSync(bin)).toBe(false);
  for (const command of ["install", "update", "uninstall", "status", "review"]) {
    const help = run([built, command, "--help"]);
    expect(help.code).toBe(0);
    expect(help.out).toContain(`Usage: yin`);
  }
  expect(existsSync(bin)).toBe(false);
  expect(run([built, "instal"]).out).toContain("Did you mean: yin install?");
});

test("--dry-run writes nothing", () => {
  expect(run([built, "install", "--dry-run"]).out).toContain("~/.pi/agent/extensions/yin.ts");
  expect(existsSync(bin)).toBe(false);
  expect(existsSync(file(".local"))).toBe(false);
  expect(existsSync(file(".pi/agent/extensions"))).toBe(false);
});

test("keeps the user's own file, and one harness's failure to itself", async () => {
  await write(".config/opencode/plugins/yin.ts", "mine");
  await write(".pi/agent/extensions", "a file where a folder should be");
  const { code, out } = run([built, "install"]);
  expect(code).toBe(2);
  expect(out).toContain("kept your own ~/.config/opencode/plugins/yin.ts");
  expect(out).toMatch(/✗ Pi /);
  expect(out).toMatch(/✓ Claude Code/);
  expect(await text(".config/opencode/plugins/yin.ts")).toBe("mine");
});

test("says what it works with when no harness is here", async () => {
  await rm(home, { recursive: true });
  await mkdir(home);
  const { code, out } = run([built, "install"]);
  expect(code).toBe(0);
  expect(out).toContain(
    "No agent harness found. Yin works with Claude Code, Codex, Pi, Oh My Pi, OpenCode, Amp, Hermes.",
  );
});

test("uninstall removes everything install wrote", async () => {
  run([built, "install"]);
  expect(run([bin, "uninstall"]).code).toBe(0);
  for (const path of [
    ".local/bin/yin",
    ".claude/skills/yin",
    ".agents/skills/yin",
    ".local/state/yin/installed.json",
  ]) {
    expect(existsSync(file(path))).toBe(false);
  }
  expect(existsSync(file(".codex/hooks.json"))).toBe(false);
  const left = Array.from(new Bun.Glob("**/*").scanSync({ cwd: home, dot: true, onlyFiles: true }));
  expect(left).toEqual([".local/state/yin/install.lock"]);
});

test("another program called yin is neither replaced nor removed", async () => {
  await write(".local/bin/yin", "#!/bin/sh\necho theirs\n");
  const installed = run([built, "install"]);
  expect(installed.code).toBe(2);
  expect(installed.out).toContain("~/.local/bin/yin is another program");
  expect(existsSync(file(".pi/agent/extensions"))).toBe(false);
  expect(run([built, "uninstall"]).out).toContain("another program");
  expect(await text(".local/bin/yin")).toContain("theirs");
});

test("edited files and the user's own beside Yin's survive install and uninstall", async () => {
  await write(".claude/skills/yin/hooks/hooks.json", '{"hooks":{}}');
  run([built, "install"]);
  expect(await text(".claude/skills/yin/hooks/hooks.json")).toBe('{"hooks":{}}');
  expect(existsSync(file(".claude/skills/yin/hooks/register.ts"))).toBe(false);

  const pi = ".pi/agent/extensions/yin.ts";
  await write(pi, (await text(pi)) + "// mine, for yin\n");
  expect(run([bin, "install"]).out).toMatch(/- Pi +kept your own/);
  expect(await text(pi)).toContain("// mine");
  expect(run([bin, "uninstall"]).out).toContain(`kept     ~/${pi}`);
  expect(run([built, "install"]).out).toMatch(/- Pi +kept your own/);
  expect(await text(pi)).toContain("// mine");
  expect(await text(".claude/skills/yin/hooks/hooks.json")).toBe('{"hooks":{}}');
});

test("a failure is never hidden by what worked", async () => {
  await write(".codex/hooks.json", "[]");
  for (const _ of ["first", "again"]) {
    const { code, out } = run([built, "install"]);
    expect(code).toBe(2);
    expect(out).toMatch(/✗ Codex /);
  }
  await rm(file(".codex/hooks.json"));
  // The record of what was written can't be kept.
  await write("state", "");
  expect(run([built, "install"], { XDG_STATE_HOME: file("state") }).code).toBe(2);
});

test("half an install script runs nothing", async () => {
  const script = await readFile(resolve(import.meta.dir, "../scripts/install.sh"), "utf8");
  const end = script.lastIndexOf("main") + "main".length;
  const env = { YIN_VERSION: "0.0.0", YIN_RELEASE_URL: "file:///nowhere" };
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
  const [pi, codexSkill, oldClaudeSkill, claudeSkill] = [
    ".pi/agent/extensions/yin.ts",
    ".agents/skills/yin/SKILL.md",
    ".claude/skills/yin/SKILL.md",
    ".claude/skills/yin/skills/yin/SKILL.md",
  ];
  const current = await text(pi);
  // What an older version would have left: its files, and its record of them.
  const state = ".local/state/yin/installed.json";
  const record = JSON.parse(await text(state));
  await write(pi, "// yin, older");
  record.files[file(pi)] = hash("// yin, older");
  // The skills older versions wrote: Codex's untouched, Claude's two one untouched and one edited.
  for (const skill of [codexSkill, oldClaudeSkill, claudeSkill]) {
    await write(skill, "old yin skill");
    record.files[file(skill)] = hash("old yin skill");
  }
  await write(state, JSON.stringify(record));
  await write(claudeSkill, "# yin, edited");

  const repo = join(root, "repo");
  await mkdir(repo);
  Bun.spawnSync(["git", "init", "-q"], { cwd: repo });
  const review = async (command: string) => {
    const child = Bun.spawn([command, "review", "--no-open", "--local"], {
      cwd: repo,
      env: { HOME: home, PATH: process.env.PATH!, YIN_BROWSER: "none" },
      stderr: "pipe",
    });
    const reader = child.stderr.getReader();
    let said = "";
    while (!said.includes("Yin is open at")) {
      const { value, done } = await reader.read();
      if (done) throw new Error(`yin exited early: ${said}`);
      said += new TextDecoder().decode(value);
    }
    child.kill();
    await child.exited;
  };
  // A build that isn't the installed one leaves the installed files alone.
  await review(built);
  expect(await text(pi)).toBe("// yin, older");
  expect(existsSync(file(oldClaudeSkill))).toBe(true);
  // Codex's old skill is all that opens `$yin` while its hook is gone, so it stays.
  const hooks = await text(".codex/hooks.json");
  await rm(file(".codex/hooks.json"));
  await review(bin);
  expect(await text(pi)).toBe(current);
  expect(existsSync(file(oldClaudeSkill))).toBe(false);
  expect(await text(claudeSkill)).toBe("# yin, edited");
  expect(await text(codexSkill)).toBe("old yin skill");
  // With the hook back, it is brought up to date: the hook answers `$yin`, the skill only lists it.
  await write(".codex/hooks.json", hooks);
  await review(bin);
  expect(await text(codexSkill)).toContain("do not run Yin yourself");
  expect(await text(".agents/skills/yin/agents/openai.yaml")).toContain("allow_implicit_invocation: false");
});

test("files an install wrote but never recorded are recorded by the next review", async () => {
  const hash = (content: string) => new Bun.CryptoHasher("sha256").update(content).digest("hex");
  run([built, "install"]);
  const pi = ".pi/agent/extensions/yin.ts";
  // Stopped after writing, before its record was saved.
  const state = ".local/state/yin/installed.json";
  const record = JSON.parse(await text(state));
  record.files = {};
  await write(state, JSON.stringify(record));
  const repo = join(root, "repo");
  await mkdir(repo);
  Bun.spawnSync(["git", "init", "-q"], { cwd: repo });
  const child = Bun.spawn([bin, "review", "--no-open", "--local"], {
    cwd: repo,
    env: { HOME: home, PATH: process.env.PATH!, YIN_BROWSER: "none" },
    stderr: "pipe",
  });
  const reader = child.stderr.getReader();
  let said = "";
  while (!said.includes("Yin is open at")) {
    const { value, done } = await reader.read();
    if (done) throw new Error(`yin exited early: ${said}`);
    said += new TextDecoder().decode(value);
  }
  child.kill();
  await child.exited;
  expect(JSON.parse(await text(state)).files[file(pi)]).toBe(hash(await text(pi)));
});

test("files Yin's own but never installed are not taken, and nothing at their paths holds up a review", async () => {
  run([built, "install"]);
  const pi = ".pi/agent/extensions/yin.ts";
  const state = ".local/state/yin/installed.json";
  const repo = join(root, "repo");
  await mkdir(repo);
  Bun.spawnSync(["git", "init", "-q"], { cwd: repo });
  const review = async () => {
    const child = Bun.spawn([bin, "review", "--no-open", "--local"], {
      cwd: repo,
      env: { HOME: home, PATH: process.env.PATH!, YIN_BROWSER: "none" },
      stderr: "pipe",
    });
    const reader = child.stderr.getReader();
    let said = "";
    const opened = (async () => {
      while (!said.includes("Yin is open at")) {
        const { value, done } = await reader.read();
        if (done) throw new Error(`yin exited early: ${said}`);
        said += new TextDecoder().decode(value);
      }
    })();
    const late = Bun.sleep(5000).then(() => "late");
    const result = await Promise.race([opened.then(() => "open"), late]);
    child.kill();
    await child.exited;
    return result;
  };
  // A pipe where Codex keeps its hooks, which nobody writes to: the review starts all the same.
  const hooks = ".codex/hooks.json";
  const hooksText = existsSync(file(hooks)) ? await text(hooks) : undefined;
  await rm(file(hooks), { force: true });
  await mkdir(join(home, ".codex"), { recursive: true });
  Bun.spawnSync(["mkfifo", file(hooks)]);
  expect(await review()).toBe("open");
  await rm(file(hooks));
  if (hooksText !== undefined) await write(hooks, hooksText);
  // A pipe where an adapter goes, which nobody writes to: the review starts all the same.
  const record = JSON.parse(await text(state));
  record.files = {};
  await write(state, JSON.stringify(record));
  await rm(file(pi));
  Bun.spawnSync(["mkfifo", file(pi)]);
  expect(await review()).toBe("open");
  expect(JSON.parse(await text(state)).files[file(pi)]).toBeUndefined();
  // Put there by a dotfiles manager, as a link to the user's own copy, exactly this version's: Yin's.
  await rm(file(pi));
  run([built, "install"]);
  const linked = join(root, "dotfiles-yin.ts");
  await Bun.write(linked, await text(pi));
  await rm(file(pi));
  await symlink(linked, file(pi));
  const unrecorded = JSON.parse(await text(state));
  delete unrecorded.files[file(pi)];
  await write(state, JSON.stringify(unrecorded));
  expect(await review()).toBe("open");
  expect(JSON.parse(await text(state)).files[file(pi)]).toBeDefined();
  // Never installed (no record), the same files placed by something else are not Yin's.
  await rm(file(pi));
  run([built, "install"]);
  await rm(file(state));
  expect(await review()).toBe("open");
  expect(existsSync(file(state))).toBe(false);
});

test("Codex keeps its old skill until its hook is in, and a hook that can't be read is a failure", async () => {
  run([built, "install"]);
  const skill = ".agents/skills/yin/SKILL.md";
  const state = ".local/state/yin/installed.json";
  const record = JSON.parse(await text(state));
  await write(skill, "old yin skill");
  record.files[file(skill)] = new Bun.CryptoHasher("sha256").update("old yin skill").digest("hex");
  await write(state, JSON.stringify(record));
  const hooks = await text(".codex/hooks.json");

  await write(".codex/hooks.json", "[]");
  expect(run([bin, "install"]).out).toMatch(/✗ Codex /);
  expect(await text(skill)).toBe("old yin skill");
  await write(".codex/hooks.json", hooks);
  expect(run([bin, "install"]).out).toMatch(/✓ Codex +\$yin/);
  expect(await text(skill)).toContain("do not run Yin yourself");

  // A hook that points at a binary that is gone does not open a review.
  await write(".codex/hooks.json", hooks.replace(`'${bin}'`, "'/gone/yin'"));
  expect(run([bin, "status"]).out).toMatch(/✗ Codex +not set up/);
  expect(run([bin, "install"]).code).toBe(0);
  expect(run([bin, "status"]).out).toMatch(/✓ Codex/);

  // Root reads any file, so the failure this needs can't be made.
  if (process.getuid?.() === 0) return;
  await chmod(file(".codex/hooks.json"), 0o000);
  try {
    const left = run([bin, "install", "--without", "codex"]);
    expect(left.code).toBe(2);
    expect(left.out).toMatch(/✗ Codex /);
  } finally {
    await chmod(file(".codex/hooks.json"), 0o644);
  }
  expect(await text(".codex/hooks.json")).toContain("hook codex");
});

test("an empty folder of the user's, where Yin would write, stays while Yin is left out there", async () => {
  await mkdir(file(".agents/skills/yin"), { recursive: true });
  run([built, "install", "--without", "codex"]);
  expect(run([bin, "uninstall"]).code).toBe(0);
  expect(existsSync(file(".agents/skills/yin"))).toBe(true);
});

test("an install from before Codex's skill gets it at the next review, while the hook runs", async () => {
  run([built, "install"]);
  // What 0.5.6 left: the hook, and no skill or record of one.
  const state = ".local/state/yin/installed.json";
  const record = JSON.parse(await text(state));
  await rm(file(".agents"), { recursive: true });
  for (const path of [".agents/skills/yin/SKILL.md", ".agents/skills/yin/agents/openai.yaml"]) {
    delete record.files[file(path)];
  }
  await write(state, JSON.stringify(record));
  const repo = join(root, "repo");
  await mkdir(repo);
  Bun.spawnSync(["git", "init", "-q"], { cwd: repo });
  const child = Bun.spawn([bin, "review", "--no-open", "--local"], {
    cwd: repo,
    env: { HOME: home, PATH: process.env.PATH!, YIN_BROWSER: "none" },
    stderr: "pipe",
  });
  const reader = child.stderr.getReader();
  let said = "";
  while (!said.includes("Yin is open at")) {
    const { value, done } = await reader.read();
    if (done) throw new Error(`yin exited early: ${said}`);
    said += new TextDecoder().decode(value);
  }
  child.kill();
  await child.exited;
  expect(await text(".agents/skills/yin/SKILL.md")).toContain("do not run Yin yourself");
  expect(Object.keys(JSON.parse(await text(state)).files)).toContain(file(".agents/skills/yin/SKILL.md"));
});

test("update runs the install script, or the manager that owns the binary", async () => {
  run([built, "install"]);
  const script = join(root, "install.sh");
  await writeFile(script, "echo from-the-script\n");
  const url = { YIN_INSTALL_SCRIPT: `file://${script}` };
  expect(run([bin, "update"], url).out).toContain("from-the-script");
  expect(run([bin, "update"], { YIN_INSTALL_SCRIPT: "file:///nowhere" }).code).toBe(2);

  // mise's folders, with an upgrade that moves its `global` link to a newer file.
  const tool = join(root, "mise/installs/github-phongndo-yin");
  for (const version of ["0.1.0", "0.2.0"]) {
    await mkdir(join(tool, version), { recursive: true });
    await copyFile(built, join(tool, version, "yin"));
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
  which) echo "${tool}/$(cat "${root}/selected")/yin" ;;
esac
`;
  await writeFile(join(tools, "mise"), upgrade, { mode: 0o755 });
  const env = { ...url, PATH: `${tools}:${process.env.PATH}` };

  run([join(tool, "0.1.0/yin"), "install"]);
  expect(await readlink(bin)).toBe(join(tool, "global/yin"));
  const linked = run([bin, "update"], env, root);
  expect(linked.out).toContain(`mise ran: upgrade --global github:phongndo/yin in ${home}`);
  expect(linked.out).toContain("Installed Yin");
  expect(linked.code).toBe(0);
  expect(await realpath(bin)).toBe(join(tool, "0.2.0/yin"));

  // A mise without `global`: a copy of what it selects, which stays mise's to update.
  await rm(join(tool, "global"));
  run([join(tool, "0.1.0/yin"), "install"]);
  expect((await lstat(bin)).isSymbolicLink()).toBe(false);
  const copied = run([bin, "update"], env, root);
  expect(copied.out).toContain(`mise ran: upgrade github:phongndo/yin in ${home}`);
  expect(copied.out).not.toContain("from-the-script");
  expect(copied.code).toBe(0);
  expect(JSON.parse(await text(".local/state/yin/installed.json")).copied_from).toBe(join(tool, "0.2.0/yin"));
});
