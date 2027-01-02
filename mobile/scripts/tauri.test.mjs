// @vitest-environment node
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
import { normalizeVersion, resolveVersion, withVersion } from "./tauri.mjs";

const noTag = () => undefined;

it("takes the release's version before the tag", () => {
  expect(resolveVersion({ DAD_VERSION: "1.2.3" }, () => "v0.9.0")).toBe("1.2.3");
  expect(resolveVersion({}, () => "v0.9.0\n")).toBe("0.9.0");
});

it("accepts the versions the product's own parser does", () => {
  for (const good of [
    "1.2.3",
    "1.2.3-alpha.0",
    "1.2.3-0a.-",
    "1.2.3+build.1",
    "1.2.3-rc.1+001",
    "18446744073709551615.0.0",
  ]) {
    expect(normalizeVersion(` v${good}\n`), good).toBe(good);
    expect(normalizeVersion(`V${good}`), good).toBe(good);
  }
});

it("refuses the versions the product's own parser does", () => {
  for (const bad of [
    "",
    "main",
    "1.2",
    "1.2.3.4",
    "01.2.3",
    "vv1.2.3",
    "1.2.3-",
    "1.2.3-.",
    "1.2.3-beta..1",
    "1.2.3-01",
    "1.2.3+",
    "1.2.3+a..b",
    "1.2.3-é",
    "18446744073709551616.0.0",
  ]) {
    expect(normalizeVersion(bad), bad).toBeUndefined();
  }
});

it("stops instead of building an app with the placeholder", () => {
  expect(() => resolveVersion({}, noTag)).toThrow("set DAD_VERSION");
  expect(() => resolveVersion({ DAD_VERSION: "1.2" }, () => "v0.9.0")).toThrow("DAD_VERSION");
});

it("gives the version to the commands that generate or build an app", () => {
  const version = () => "1.2.3-rc.1+build.5";
  expect(withVersion(["android", "init"], version)).toEqual([
    "android",
    "init",
    "--config",
    '{"version":"1.2.3-rc.1+build.5"}',
  ]);
  // iOS also gets a build number, which has a narrower form.
  expect(withVersion(["ios", "build", "--debug", "--", "-v"], version)).toEqual([
    "ios",
    "build",
    "--config",
    '{"version":"1.2.3-rc.1+build.5","bundle":{"iOS":{"bundleVersion":"1.2.3"}}}',
    "--debug",
    "--",
    "-v",
  ]);
});

it("leaves every other command alone, without looking for a version", () => {
  const version = () => {
    throw new Error("not needed");
  };
  for (const args of [
    [],
    ["icon", "logo.svg"],
    ["android", "android-studio-script", "--target", "aarch64"],
    ["ios", "xcode-script", "-v"],
    ["android", "build", "--help"],
  ]) {
    expect(withVersion(args, version)).toEqual(args);
  }
});

it("keeps the placeholder in every manifest, as the desktop app does", () => {
  const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
  expect(JSON.parse(read("package.json")).version).toBe("0.1.0");
  expect(JSON.parse(read("src-tauri/tauri.conf.json")).version).toBe("0.1.0");
  expect(read("src-tauri/Cargo.toml")).toContain('\nversion = "0.1.0"\n');
});
