import { describe, expect, it } from "vitest";

import { reviewDeckChangedNotice } from "./projectTrust";
import { isWindowsPath, windowsCommandWord } from "./windowsCommand";

const revoke = (project: string, orchestration: string) =>
  reviewDeckChangedNotice({ busy: true, view: { project, orchestration } }).detail;

describe("a command shown for a person on a Windows deck's host", () => {
  it("quotes a word as the Rust pasted_command_word does", () => {
    for (const [word, expected] of [
      ["C:\\Users\\RUNNER~1\\proj", "C:\\Users\\RUNNER~1\\proj"],
      ["C:\\a b", '"C:\\a b"'],
      ["C:\\a b\\", '"C:\\a b\\\\"'],
      ["a,b", '"a,b"'],
      ["@team", '"@team"'],
      ["100%", '"100%"'],
      ["", '""'],
      ["$(calc)", "'$(calc)'"],
      ["'; calc; '$", "'''; calc; ''$'"],
      ["\u2019; calc; $", "'\u2019\u2019; calc; $'"],
    ]) {
      expect(windowsCommandWord(word), word).toBe(expected);
    }
  });

  it("knows a Windows path by its drive or share", () => {
    expect(["C:\\a", "\\\\server\\share"].every(isWindowsPath)).toBe(true);
    expect(["/work/a b", "C:", "a\\b"].some(isWindowsPath)).toBe(false);
  });

  it("quotes the command that takes an approval back only for a Windows project", () => {
    expect(revoke("C:\\a b", "my team")).toContain('trust revoke "C:\\a b" --orchestration "my team" on that');
    expect(revoke("C:\\proj", "team")).toContain("trust revoke C:\\proj --orchestration team on that");
    expect(revoke("/work/a b", "team")).toContain("trust revoke /work/a b --orchestration team on that");
  });
});
