// Runs the Tauri CLI with the product's version: `pnpm tauri …` comes here.
//
// The manifests carry the placeholder 0.1.0, as desktop/'s do. The commands that
// generate or build an app get the real version through `--config`. The generated
// Xcode and Gradle projects call `pnpm tauri` too, with other subcommands, and
// the CLI hands those the configuration itself.

import { execFileSync, spawnSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const VERSIONED = ["init", "dev", "build", "run"];

const NUMBER = "(?:0|[1-9]\\d*)";
const PRERELEASE_PART = `(?:${NUMBER}|\\d*[A-Za-z-][0-9A-Za-z-]*)`;
const SEMVER = new RegExp(
  `^((${NUMBER})\\.(${NUMBER})\\.(${NUMBER}))` +
    `(?:-${PRERELEASE_PART}(?:\\.${PRERELEASE_PART})*)?(?:\\+[0-9A-Za-z-]+(?:\\.[0-9A-Za-z-]+)*)?$`,
);
const U64_MAX = 2n ** 64n - 1n;

/**
 * The version without a leading `v`, or undefined when it is not one. It accepts
 * what `normalize_version` in build_version_resolve.rs does: SemVer, with each
 * of the three numbers in a `u64`, as Rust's `semver` crate reads it.
 */
export function normalizeVersion(candidate) {
  const version = candidate.trim().replace(/^v/i, "");
  const numbers = SEMVER.exec(version)?.slice(2, 5);
  return numbers?.every((number) => BigInt(number) <= U64_MAX) ? version : undefined;
}

/**
 * The release's `DAD_VERSION`, else the newest tag before this commit, which is
 * what the root `build.rs` does. That one falls back to a marked placeholder;
 * a phone's version field has no room for the mark, so this one stops.
 */
export function resolveVersion(env, latestTag) {
  const source = env.DAD_VERSION ? "DAD_VERSION" : "git describe";
  const candidate = env.DAD_VERSION || latestTag();
  const version = candidate && normalizeVersion(candidate);
  if (!version) {
    throw new Error(`no version from ${source} (${JSON.stringify(candidate ?? "")}): set DAD_VERSION=X.Y.Z`);
  }
  return version;
}

/** `args` with the version added when they generate or build an app. */
export function withVersion(args, version) {
  const [platform, command, ...rest] = args;
  if (!["android", "ios"].includes(platform) || !VERSIONED.includes(command)) return args;
  if (rest.includes("--help") || rest.includes("-h")) return args;
  const config = { version: version() };
  // iOS's build number is digits and dots, and the CLI would put build metadata in it.
  if (platform === "ios") config.bundle = { iOS: { bundleVersion: SEMVER.exec(config.version)[1] } };
  return [platform, command, "--config", JSON.stringify(config), ...rest];
}

function latestTag() {
  try {
    return execFileSync("git", ["describe", "--tags", "--abbrev=0"], {
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    });
  } catch {
    return undefined;
  }
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  let args;
  try {
    args = withVersion(process.argv.slice(2), () => resolveVersion(process.env, latestTag));
  } catch (error) {
    console.error(`tauri: ${error.message}`);
    process.exit(1);
  }
  // The desktop's wrapper finds the library the CLI needs in a devbox shell.
  const wrapper = join(dirname(fileURLToPath(import.meta.url)), "../../desktop/scripts/tauri.sh");
  const result = spawnSync("sh", [wrapper, ...args], { stdio: "inherit" });
  if (result.error) console.error(`tauri: ${result.error.message}`);
  process.exit(result.status ?? 1);
}
