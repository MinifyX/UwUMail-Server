import { describe, expect, it } from "vitest";
import {
  addressesOf,
  approvalIdOf,
  byConversation,
  readImplied,
  scopeGroups,
  toggleScope,
  type AiActivity,
} from "./model";

describe("scopes", () => {
  it("brings the read scope along and keeps it while a write scope needs it", () => {
    const on = toggleScope([], "mcp:mail.send", true);
    expect(on.sort()).toEqual(["mcp:mail.read", "mcp:mail.send"]);
    expect(readImplied(on, "mcp:mail.read")).toBe(true);
    expect(readImplied(on, "mcp:calendar.read")).toBe(false);
    expect(toggleScope(on, "mcp:mail.send", false)).toEqual(["mcp:mail.read"]);
    expect(toggleScope([...on, "mcp:rules.read"], "mcp:mail.read", false)).toEqual(["mcp:rules.read"]);
  });

  it("groups by area in the given order", () => {
    expect(scopeGroups(["mcp:mail.read", "mcp:mail.write", "mcp:rules.read"])).toEqual([
      { area: "mail", scopes: ["mcp:mail.read", "mcp:mail.write"] },
      { area: "rules", scopes: ["mcp:rules.read"] },
    ]);
  });
});

describe("approvals", () => {
  it("takes the id with or without the JMAP prefix", () => {
    expect(approvalIdOf("17")).toBe(17);
    expect(approvalIdOf("q17")).toBe(17);
    expect(approvalIdOf("p17")).toBeNull();
    expect(approvalIdOf("17<script>")).toBeNull();
  });

  it("reads addresses in every shape the details use", () => {
    expect(addressesOf("sam@example.net")).toEqual([{ name: "", email: "sam@example.net" }]);
    expect(addressesOf([{ name: "Sam", email: "sam@example.net", known: true }, { name: 3 }])).toEqual([
      { name: "Sam", email: "sam@example.net", known: true },
    ]);
    expect(addressesOf(null)).toEqual([]);
  });
});

describe("activity", () => {
  it("groups entries by conversation, keeping their order", () => {
    const entry = (id: number, session: string) => ({ id, session, connection: "Claude" }) as AiActivity;
    const groups = byConversation([entry(3, "b"), entry(2, "a"), entry(1, "b")]);
    expect(groups.map((group) => [group.session, group.entries.map((e) => e.id)])).toEqual([
      ["b", [3, 1]],
      ["a", [2]],
    ]);
  });
});
