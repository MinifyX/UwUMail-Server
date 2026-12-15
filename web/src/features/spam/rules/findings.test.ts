import type { TFunction } from "i18next";
import { describe, expect, it } from "vitest";
import type { RuleFinding } from "@/lib/api";
import { findingText, removable } from "./findings";

const t = ((key: string, values?: Record<string, unknown>) =>
  values ? `${key} ${JSON.stringify(values)}` : key) as unknown as TFunction;

const finding = (change: Partial<RuleFinding>): RuleFinding => ({
  kind: "redundant",
  type: "sender",
  id: 2,
  other: { type: "sender", value: "*nl-*", scope: { type: "account", id: 7, name: "leni@example.org" } },
  ...change,
});

describe("findingText", () => {
  it("names the other rule, and its scope only when it is not the rule's own", () => {
    expect(findingText(finding({}), "account:leni@example.org", t)).toBe(
      'spam.rules.check.redundant {"other":"*nl-*"}',
    );
    expect(findingText(finding({}), "own", t)).toBe('spam.rules.check.redundant {"other":"*nl-*"}');
    const server = finding({
      kind: "ineffective",
      full: false,
      other: { type: "sender", value: "example.com", scope: { type: "server" } },
    });
    expect(findingText(server, "own", t)).toBe(
      'spam.rules.check.ineffectivePartly {"other":"example.com (spam.rules.scope.server)"}',
    );
  });

  it("only offers superfluous and doubled rules for the cleanup", () => {
    expect([finding({}), finding({ kind: "duplicate" }), finding({ kind: "conflict" })].map(removable)).toEqual([
      true,
      true,
      false,
    ]);
  });
});
