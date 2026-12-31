/**
 * Makes a WUPI release in one command, from the repo root:
 *
 *   bun release                 0.1.0 -> 0.1.1, build, publish
 *   bun release --minor         0.1.0 -> 0.2.0
 *   bun release --major         0.1.0 -> 1.0.0
 *   bun release --no-release    bump and build, but don't publish (the files stay in the bundle folder)
 *   bun release --notes "Faster stories and a new sky."   (left out, the release has no description)
 *
 * Before releasing, write the new version's What's New at the top of src/lib/app/whatsNew.ts: cute,
 * girly, simple words and no dashes. Every WUPI shows it once after updating, and nothing is
 * published without it.
 *
 * It sets the version everywhere, builds the signed 64 bit installer, publishes WupiSetup.exe and
 * latest.json as a GitHub release on ChloeNeko/WUPI, commits and tags the version, and pushes main
 * and the tag, so the source on GitHub always matches the release. Every installed WUPI finds the
 * update the next time it starts. Once it's published, the installer files are deleted from this
 * PC: GitHub has them.
 *
 * Needs the GitHub CLI signed in once (winget install GitHub.cli, then gh auth login) and the
 * signing key at Keys\wupi.key in this folder, which git ignores: it never goes to GitHub or into a
 * release, and nothing is released while git could see it.
 *
 * Keep a copy of that key somewhere safe. Installed copies only take updates signed with it, and
 * WUPI holds just its public half, so a lost key means everyone downloads the next version by hand
 * once (the first key was lost after 0.4.0).
 */
import { spawnSync } from "node:child_process";
import { copyFileSync, existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { newsFor, newsProblem } from "../src/lib/app/whatsNew";

const REPO = "ChloeNeko/WUPI";
const ROOT = join(import.meta.dir, "..");
const KEY = join(ROOT, "Keys", "wupi.key");
const BUNDLE = join(ROOT, "src-tauri", "target", "release", "bundle", "nsis");

const pink = (s: string) => `\x1b[95m${s}\x1b[0m`;
const red = (s: string) => `\x1b[91m${s}\x1b[0m`;
const green = (s: string) => `\x1b[92m${s}\x1b[0m`;

function fail(why: string): never {
  console.error(`\n  ${red(why)}\n`);
  process.exit(1);
}

function step(what: string) {
  console.log(`\n${pink("==>")} ${what}`);
}

/** Runs a command; quiet ones hand back their output instead of printing it. */
function run(cmd: string, args: string[], opts: { quiet?: boolean; env?: Record<string, string> } = {}) {
  const r = spawnSync(cmd, args, {
    cwd: ROOT,
    stdio: opts.quiet ? "pipe" : "inherit",
    env: { ...process.env, ...opts.env },
    encoding: "utf8",
  });
  return { ok: r.status === 0, out: `${r.stdout ?? ""}${r.stderr ?? ""}` };
}

// What was asked.
const args = process.argv.slice(2);
const flag = (f: string) => args.includes(f);
const notesAt = args.indexOf("--notes");
const publish = !flag("--no-release");
const known = ["--major", "--minor", "--patch", "--no-release", "--notes"];
const unknown = args.filter((a, i) => a.startsWith("--") && !known.includes(a) && args[i - 1] !== "--notes");
if (unknown.length) fail(`Unknown option ${unknown[0]}. Use --major, --minor, --no-release or --notes "..."`);

// The next version.
const files = {
  conf: join(ROOT, "src-tauri", "tauri.conf.json"),
  pkg: join(ROOT, "package.json"),
  cargo: join(ROOT, "src-tauri", "Cargo.toml"),
};
const before = Object.fromEntries(Object.entries(files).map(([k, f]) => [k, readFileSync(f, "utf8")])) as Record<keyof typeof files, string>;
const current = /"version":\s*"(\d+)\.(\d+)\.(\d+)"/.exec(before.conf);
if (!current) fail("Couldn't read the version in tauri.conf.json");
let [major, minor, patch] = current.slice(1).map(Number);
if (flag("--major")) [major, minor, patch] = [major + 1, 0, 0];
else if (flag("--minor")) [minor, patch] = [minor + 1, 0];
else patch += 1;
const version = `${major}.${minor}.${patch}`;
const tag = `v${version}`;
// Releases go out with no description unless one is given.
const notes = notesAt >= 0 && args[notesAt + 1] ? args[notesAt + 1] : "";

// Checks, before anything changes.
if (!existsSync(KEY)) fail(`The signing key isn't at ${KEY}`);
for (const f of [KEY, `${KEY}.pub`]) if (!run("git", ["check-ignore", "-q", f], { quiet: true }).ok) fail(`Git doesn't ignore ${f}, so it could end up on GitHub. Put /Keys/ back in .gitignore.`);
if (publish) {
  const news = newsFor(version);
  if (!news) fail(`There's no What's New for ${version}. Write one at the top of src/lib/app/whatsNew.ts first.`);
  const wrong = newsProblem(news);
  if (wrong) fail(`The What's New for ${version} ${wrong}. Fix it in src/lib/app/whatsNew.ts first.`);
  if (!run("gh", ["--version"], { quiet: true }).ok) fail("The GitHub CLI isn't installed. Run: winget install GitHub.cli (then open a new terminal)");
  if (!run("gh", ["auth", "status"], { quiet: true }).ok) fail("Sign the GitHub CLI in first: gh auth login");
  if (run("gh", ["release", "view", tag, "--repo", REPO], { quiet: true }).ok) fail(`${tag} is already released.`);
}

console.log(`\n  WUPI ${current.slice(1).join(".")} ${pink("->")} ${version}${publish ? "" : " (not published)"}`);

// The version, everywhere it's written.
step(`Setting the version to ${version}`);
writeFileSync(files.conf, before.conf.replace(/"version":\s*"[^"]*"/, `"version": "${version}"`));
writeFileSync(files.pkg, before.pkg.replace(/"version":\s*"[^"]*"/, `"version": "${version}"`));
writeFileSync(files.cargo, before.cargo.replace(/^version\s*=\s*"[^"]*"/m, `version = "${version}"`));
const undo = () => Object.entries(files).forEach(([k, f]) => writeFileSync(f, before[k as keyof typeof files]));

// The installer, signed for the updater.
step("Building the installer (a few minutes)");
const built = join(BUNDLE, `WUPI_${version}_x64-setup.exe`);
const sig = `${built}.sig`;
rmSync(built, { force: true });
rmSync(sig, { force: true });
run("bun", ["tauri", "build"], { env: { TAURI_SIGNING_PRIVATE_KEY: readFileSync(KEY, "utf8"), TAURI_SIGNING_PRIVATE_KEY_PASSWORD: "" } });
if (!existsSync(built) || !existsSync(sig)) {
  undo();
  fail("The build failed, so the version was put back. Nothing was released.");
}

// What goes on GitHub: the installer under a name that never changes, and what the updater reads.
const setup = join(BUNDLE, "WupiSetup.exe");
const latest = join(BUNDLE, "latest.json");
copyFileSync(built, setup);
writeFileSync(
  latest,
  JSON.stringify(
    {
      version,
      notes,
      pub_date: new Date().toISOString().replace(/\.\d+Z$/, "Z"),
      platforms: {
        "windows-x86_64": {
          signature: readFileSync(sig, "utf8").trim(),
          url: `https://github.com/${REPO}/releases/download/${tag}/WupiSetup.exe`,
        },
      },
    },
    null,
    2,
  ),
);

if (publish) {
  step(`Publishing ${tag} to GitHub`);
  if (!run("gh", ["release", "create", tag, setup, latest, "--repo", REPO, "--title", `WUPI ${version}`, "--notes", notes, "--latest"]).ok) {
    undo();
    fail(`GitHub didn't take the release, so the version was put back. Run it again once that's sorted.`);
  }
}

// The version change. Its message is one invisible character (a zero width space), so GitHub
// shows nothing at all beside the files; an empty one shows "No commit message".
run("git", ["add", "src-tauri/tauri.conf.json", "src-tauri/Cargo.toml", "src-tauri/Cargo.lock", "package.json"], { quiet: true });
run("git", ["commit", "-m", "​"], { quiet: true });
run("git", ["tag", "-f", tag], { quiet: true });

// The source goes up with it, so GitHub always has what was released. Publishing made the tag on
// GitHub at whatever main was there, so it's moved to this commit.
if (publish) {
  step("Pushing the source to GitHub");
  // A push can be turned down only because the same commit is already on its way (the repo's
  // post-commit hook pushes too), so what counts is what GitHub has, not what the push said.
  const arrived = () => {
    const head = run("git", ["rev-parse", "HEAD"], { quiet: true }).out.trim();
    const live = run("git", ["ls-remote", "origin", "refs/heads/main", `refs/tags/${tag}`], { quiet: true });
    return live.ok && live.out.includes(`${head}\trefs/heads/main`) && live.out.includes(`${head}\trefs/tags/${tag}`);
  };
  let there = false;
  let said = "";
  for (let attempt = 1; attempt <= 2 && !there; attempt++) {
    said = run("git", ["push", "origin", "main"], { quiet: true }).out + run("git", ["push", "--force", "origin", tag], { quiet: true }).out;
    there = arrived();
  }
  if (!there) console.error(`\n  ${red("The release is out, but the source didn't reach GitHub:")}\n${said}`);

  // The release is on GitHub, so its installer files don't pile up here. One that's in use stays,
  // and the next release takes it.
  try {
    rmSync(BUNDLE, { recursive: true, force: true });
  } catch (e) {
    console.error(`\n  The installer files couldn't be deleted from ${BUNDLE}: ${e}`);
  }
}

console.log(
  publish
    ? `\n  ${green(`WUPI ${version} is out.`)} Installed copies update on their next start.\n  New users: https://github.com/${REPO}/releases/latest/download/WupiSetup.exe\n`
    : `\n  ${green(`WUPI ${version} is built.`)} WupiSetup.exe and latest.json are in ${BUNDLE}\n`,
);
