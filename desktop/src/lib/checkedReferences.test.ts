import { describe, expect, it } from "vitest";
import type { CheckedRef } from "../types";
import { checkedRefLabels, isIssueUrl, referenceUrl } from "./checkedReferences";

const issue = (labels: { name: string; color?: string }[]): CheckedRef => ({
  field: "issue", kind: "issue", claim: "#3", repo: "o/r", number: 3, url: "https://github.com/o/r/issues/3",
  result: { status: "checked", state: "open", checked_at: "2026-11-20T10:00:00Z", stale: false, labels },
});

describe("checked references", () => {
  /// Scenario: ask which addresses an issue badge may open. Only a github.com issue's own page by its number, with at most a trailing slash, opens; a page under it, a query, a fragment, number 0 or a leading zero, another site, plain http, a login or another port does not; an explicit :443 is the same address and does.
  it("an issue badge opens only an issue's own numbered page", () => {
    for (const good of [
      "https://github.com/o/r/issues/1",
      "https://github.com/vfarcic/dot-agent-deck/issues/2418",
      "https://github.com/o/r/issues/3/",
      "https://github.com:443/o/r/issues/3",
    ]) {
      expect(isIssueUrl(good), good).toBe(true);
      expect(referenceUrl({ url: good }), good).toBe(good);
    }
    for (const bad of [
      "https://github.com/o/r/issues/1/anything",
      "https://github.com/o/r/issues/1?return_to=https://example.com",
      "https://github.com/o/r/issues/1?",
      "https://github.com/o/r/issues/1#issuecomment-1",
      "https://github.com/o/r/issues/0",
      "https://github.com/o/r/issues/01",
      "https://github.com/o/r/issues",
      "https://github.com/o/r/issues/abc",
      "https://github.com/o/r/pull/1",
      "https://github.com.evil.example/o/r/issues/1",
      "http://github.com/o/r/issues/1",
      "https://user:pass@github.com/o/r/issues/1",
      "https://github.com:8443/o/r/issues/1",
    ]) {
      expect(isIssueUrl(bad), bad).toBe(false);
    }
  });

  /// Scenario: a malformed daemon sends too many issue labels, overlong names, or a usable label after 1,000 invalid entries. At most 20 names of at most 50 characters are kept, and the scan stops before the distant entry.
  it("bounds an issue's labels", () => {
    const many = Array.from({ length: 100 }, (_, at) => ({ name: `label-${at}-` + "x".repeat(100), color: "D73A4A" }));
    const kept = checkedRefLabels(issue(many));
    expect(kept.map((label) => label.name)).toEqual(many.slice(0, 20).map((label) => label.name.slice(0, 50)));
    expect(kept.every((label) => label.color === "d73a4a")).toBe(true);
    expect(checkedRefLabels(issue([...Array.from({ length: 1000 }, () => ({ name: "" })), { name: "far away" }]))).toEqual([]);
  });
});
