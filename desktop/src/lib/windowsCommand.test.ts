import { describe, expect, it } from "vitest";

import { reviewDeckChangedNotice } from "./projectTrust";
import { isWindowsPath, windowsCommandWord, pathName } from "./windowsCommand";

const revoke = (project: string, orchestration: string) =>
  reviewDeckChangedNotice({ busy: true, view: { project, orchestration } }).detail;

const HOSTILE = [
  "$ & calc & ",
  "%CMDCMDLINE:~0,1% & calc & ",
  'my team" --yes',
  "$(calc)",
  "a`b",
  "a\u201d; calc",
  "a!b",
  "a\ncalc",
  "a\u2028calc",
  "a\u202eb",
];

describe("a command shown for a person on a Windows deck's host", () => {
  it("quotes a word as the Rust pasted_untrusted_word does", () => {
    for (const [word, expected] of [
      ["C:\\Users\\RUNNER~1\\proj", "C:\\Users\\RUNNER~1\\proj"],
      ["C:\\a b", '"C:\\a b"'],
      ["C:\\a b\\", '"C:\\a b\\\\"'],
      ["a,b", '"a,b"'],
      ["@team", '"@team"'],
      ["a & calc", '"a & calc"'],
      ["it\u2019s", '"it\u2019s"'],
      ["", '""'],
    ]) {
      expect(windowsCommandWord(word), word).toBe(expected);
    }
  });

  it("gives no word for text a Windows shell could take for something else", () => {
    for (const word of HOSTILE) expect(windowsCommandWord(word), word).toBeUndefined();
  });

  it("shows no command for such a name or folder, and says what to do instead", () => {
    for (const [project, name] of [...HOSTILE.map((hostile) => ["C:\\a", hostile] as const), ["C:\\$a", "team"] as const]) {
      const detail = revoke(project, name);
      expect(detail).not.toContain("dot-agent-deck trust");
      expect(detail).toContain("change a command or prompt of that orchestration");
    }
    expect(revoke("/work/a", "$ & calc & ")).toContain("trust revoke /work/a --orchestration $ & calc &  on that");
  });

  it("knows a Windows path by its drive or share", () => {
    expect(["C:\\a", "\\\\server\\share"].every(isWindowsPath)).toBe(true);
    expect(["/work/a b", "C:", "a\\b"].some(isWindowsPath)).toBe(false);
  });

  it("names a folder by the rules of the deck's platform", () => {
    for (const [path, name] of [
      ["/home/me/app", "app"], ["/home/me/a\\b", "a\\b"], ["/", ""],
      ["C:\\Users\\me\\app", "app"], ["C:/Users/me/app", "app"], ["\\\\?\\C:\\Users\\me\\app\\", "app"],
      ["\\\\server\\share\\app", "app"], ["\\\\?\\UNC\\server\\share\\app", "app"],
      ["C:\\", ""], ["\\\\?\\C:\\", ""], ["\\\\server\\share", ""],
    ]) expect(pathName(path)).toBe(name);
  });

  it("quotes the command that takes an approval back only for a Windows project", () => {
    expect(revoke("C:\\a b", "my team")).toContain('trust revoke "C:\\a b" --orchestration "my team" on that');
    expect(revoke("C:\\proj", "team")).toContain("trust revoke C:\\proj --orchestration team on that");
    expect(revoke("\\\\?\\C:\\proj", "team")).toContain("trust revoke C:\\proj --orchestration team on that");
    expect(revoke("/work/a b", "team")).toContain("trust revoke /work/a b --orchestration team on that");
  });
});
