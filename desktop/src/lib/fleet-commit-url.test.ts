import { describe, expect, it } from "vitest";
import { isCommitUrl } from "./checkedReferences";
import cases from "./commitUrlCases.json";

/*
 * Issue #2616, audit finding S4: the webview's commit-URL guard answers every
 * address in the matrix exactly as `pr_browser::is_commit_url` does — the
 * native test (`a_default_branch_commit_opens_the_browser_too`) reads the same
 * file, so a case added there runs on both sides.
 */
describe("isCommitUrl — the commit addresses the in-app browser opens (issue #2616)", () => {
  it("the shared matrix has cases on both sides", () => {
    expect(cases.accept.length).toBeGreaterThan(0);
    expect(cases.refuse.length).toBeGreaterThan(0);
  });

  it.each(cases.accept)("opens %j", (address) => {
    expect(isCommitUrl(address)).toBe(true);
  });

  it.each(cases.refuse)("refuses %j", (address) => {
    expect(isCommitUrl(address)).toBe(false);
  });
});
