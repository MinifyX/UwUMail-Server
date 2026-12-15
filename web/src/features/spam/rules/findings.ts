import type { TFunction } from "i18next";
import type { Rule, RuleFinding } from "@/lib/api";
import { scopeKey, scopeLabel } from "./scope";

/** The findings about one rule. */
export function findingsOf(rule: Pick<Rule, "type" | "id">, findings: RuleFinding[]): RuleFinding[] {
  return findings.filter((finding) => finding.type === rule.type && finding.id === rule.id);
}

/** Deleting these changes nothing, so the cleanup may take them. */
export function removable(finding: RuleFinding): boolean {
  return finding.kind === "redundant" || finding.kind === "duplicate";
}

/**
 * A finding in a few words, e.g. "inside *nl-*" or "no effect: example.com (whole server) blocks it". The other
 * rule's scope is named when it is not `ownScope`, the scope of the rule the finding is about ("own" for one's own list).
 */
export function findingText(finding: RuleFinding, ownScope: string, t: TFunction): string {
  const same =
    scopeKey(finding.other.scope) === ownScope || (ownScope === "own" && finding.other.scope.type === "account");
  const other = same ? finding.other.value : `${finding.other.value} (${scopeLabel(finding.other.scope, t)})`;
  switch (finding.kind) {
    case "redundant":
      return t("spam.rules.check.redundant", { other });
    case "duplicate":
      return t("spam.rules.check.duplicate", { other });
    case "ineffective":
      return finding.full
        ? t("spam.rules.check.ineffective", { other })
        : t("spam.rules.check.ineffectivePartly", { other });
    case "conflict":
      return finding.wins
        ? t("spam.rules.check.conflictWins", { other })
        : t("spam.rules.check.conflictLoses", { other });
  }
}
