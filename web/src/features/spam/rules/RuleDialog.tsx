import { Button, Field, Segmented, Select, TextInput, ICONS, Icon, Dialog } from "@uwusuite/design";
import { useMutation } from "@tanstack/react-query";
import { useId, useState, type FormEvent } from "react";
import { useT } from "@/i18n";
import {
  api,
  type NewRule,
  type Rule,
  type RuleChange,
  type RuleCheck,
  type RuleFinding,
  type SenderKind,
} from "@/lib/api";
import { useErrorText } from "@/lib/errors";
import { formatNumber } from "@/lib/format";
import { guessSenderKind } from "../senders";
import { ExpiryField } from "./ExpiryField";
import { ScopePicker } from "./ScopePicker";
import { findingText } from "./findings";
import { scopeKey } from "./scope";

const KINDS: SenderKind[] = ["address", "domain", "pattern", "ip", "host"];

export type RuleDraft = {
  type: "sender" | "word";
  list: "allow" | "block";
  scope: string;
};

/**
 * One rule, new or to change: what it is (a sender to allow or block, or a word that adds points), for whom,
 * and until when. Everything a rule can hold is here, the rarer parts below the common ones.
 */
export function RuleDialog({
  open,
  onClose,
  onSaved,
  admin,
  base,
  rule,
  initial,
  defaultPoints,
  maxPoints,
}: {
  open: boolean;
  onClose: () => void;
  onSaved: (rule: Rule) => void;
  admin: boolean;
  /** /api/admin/spam or /api/account/spam */
  base: string;
  /** The rule to change; a new one without. */
  rule?: Rule | null;
  initial?: Partial<RuleDraft>;
  defaultPoints: number;
  maxPoints: number;
}) {
  const { t, i18n } = useT();
  const errorText = useErrorText();
  const editing = Boolean(rule);
  const [type, setType] = useState<"sender" | "word">(rule?.type ?? initial?.type ?? "sender");
  const [list, setList] = useState<"allow" | "block">(
    rule?.list === "allow" ? "allow" : rule ? "block" : (initial?.list ?? "block"),
  );
  const [value, setValue] = useState(rule?.value ?? "");
  // Changing a rule keeps its kind unless the value or the kind itself changes.
  const [kind, setKind] = useState<SenderKind | "auto">("auto");
  const [note, setNote] = useState(rule?.note ?? "");
  const [points, setPoints] = useState(rule?.points != null ? String(rule.points) : "");
  const [scope, setScope] = useState(rule ? scopeKey(rule.scope) : (initial?.scope ?? "server"));
  const [expiresAt, setExpiresAt] = useState<number | null>(rule?.expiresAt ?? null);

  const parsedPoints = points.trim() === "" ? null : Number(points.replace(",", "."));
  const pointsInvalid =
    parsedPoints !== null && (!Number.isFinite(parsedPoints) || parsedPoints < 0.1 || parsedPoints > maxPoints);

  const save = useMutation({
    mutationFn: () => {
      if (rule) {
        const change: RuleChange = { note, expiresAt };
        if (value.trim() !== rule.value) change.value = value;
        if (rule.type === "sender") {
          change.list = list;
          if (kind !== "auto") change.kind = kind;
        } else {
          change.points = parsedPoints;
        }
        if (admin && scope !== scopeKey(rule.scope)) change.scope = scope;
        return api<Rule>(`${base}/rules/${rule.type}/${rule.id}`, { method: "PATCH", body: change });
      }
      const body: NewRule = { type, value, note, expiresAt, ...(admin ? { scope } : {}) };
      if (type === "sender") {
        body.list = list;
        if (kind !== "auto") body.kind = kind;
      } else {
        body.points = parsedPoints;
      }
      return api<Rule>(`${base}/rules`, { method: "POST", body });
    },
    onSuccess: (saved) => onSaved(saved),
  });

  // Before saving, the rule check says whether the rule would change nothing or be overridden; saving
  // again with the same draft goes ahead anyway.
  const draftKey = JSON.stringify([type, list, kind, value.trim(), scope, expiresAt]);
  const [checked, setChecked] = useState<{ key: string; findings: RuleFinding[] } | null>(null);
  const warnings = checked?.key === draftKey ? checked.findings : [];
  const [checking, setChecking] = useState(false);
  const submit = async (event: FormEvent) => {
    event.preventDefault();
    if (checked?.key === draftKey) {
      save.mutate();
      return;
    }
    let found: RuleFinding[] = [];
    setChecking(true);
    try {
      const body = {
        type,
        value,
        expiresAt,
        ...(type === "sender" ? { list, ...(kind !== "auto" ? { kind } : {}) } : {}),
        ...(admin ? { scope } : {}),
        ...(rule ? { except: { type: rule.type, id: rule.id } } : {}),
      };
      const result = await api<RuleCheck>(`${base}/rules/check`, { method: "POST", body });
      found = result.findings.filter((finding) => finding.kind !== "conflict");
    } catch {
      // Saving says what is wrong with the value.
    } finally {
      setChecking(false);
    }
    if (found.length > 0) setChecked({ key: draftKey, findings: found });
    else save.mutate();
  };
  const guessed = value.trim() ? guessSenderKind(value) : null;
  const formId = useId();

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={editing ? t("spam.rules.dialog.editTitle") : t("spam.rules.dialog.newTitle")}
      footer={
        <>
          <Button onClick={onClose}>{t("common.cancel")}</Button>
          <Button
            type="submit"
            form={formId}
            variant="primary"
            busy={save.isPending || checking}
            disabled={!value.trim() || pointsInvalid}
          >
            {warnings.length > 0
              ? t("spam.rules.check.saveAnyway")
              : editing
                ? t("common.save")
                : t("spam.rules.dialog.add")}
          </Button>
        </>
      }
    >
      <form id={formId} className="flex flex-col gap-4 px-6 pt-2 pb-6" onSubmit={(event) => void submit(event)}>
        {!editing && (
          <Segmented<"sender" | "word">
            label={t("spam.rules.dialog.type")}
            value={type}
            onChange={setType}
            options={[
              { value: "sender", label: t("spam.rules.types.sender") },
              { value: "word", label: t("spam.rules.types.word") },
            ]}
          />
        )}

        {type === "sender" && (
          <div className="grid gap-2 sm:grid-cols-2" role="radiogroup" aria-label={t("spam.rules.dialog.what")}>
            {(["block", "allow"] as const).map((option) => (
              <label
                key={option}
                className={`relative flex cursor-pointer items-start gap-3 rounded-control border px-3.5 py-3 text-left transition-colors has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-offset-2 has-[:focus-visible]:outline-accent ${
                  list === option ? "border-accent bg-accent-tint/50" : "border-line hover:border-faint/60"
                }`}
              >
                <input
                  type="radio"
                  name={`${formId}-list`}
                  className="sr-only"
                  checked={list === option}
                  onChange={() => setList(option)}
                />
                {option === "block" ? (
                  <Icon icon={ICONS.block} className="mt-0.5 size-4 shrink-0 text-danger-ink" aria-hidden />
                ) : (
                  <Icon icon={ICONS.done} className="mt-0.5 size-4 shrink-0 text-success-ink" aria-hidden />
                )}
                <span className="flex flex-col gap-0.5">
                  <span className="text-sm font-semibold">{t(`spam.rules.lists.${option}`)}</span>
                  <span className="text-[12px] text-muted">{t(`spam.rules.dialog.${option}Hint`)}</span>
                </span>
              </label>
            ))}
          </div>
        )}

        <Field
          label={type === "sender" ? t("spam.senders.value") : t("spam.rules.dialog.word")}
          hint={
            type === "sender"
              ? kind === "auto" && guessed && value.trim() !== rule?.value
                ? t("spam.senders.guessed", { kind: t(`spam.senders.kinds.${guessed}`) })
                : t("spam.senders.valueHint")
              : t("spam.words.entriesHint")
          }
        >
          {(id) => (
            <TextInput
              id={id}
              autoFocus
              required
              autoCapitalize="none"
              spellCheck={false}
              className="font-mono"
              placeholder={
                type === "sender" ? t("spam.senders.valuePlaceholder") : t("spam.rules.dialog.wordPlaceholder")
              }
              value={value}
              onChange={(event) => setValue(event.target.value)}
            />
          )}
        </Field>

        <div className="grid gap-4 sm:grid-cols-2">
          {admin && (
            <Field label={t("spam.senders.scope")}>
              {() => <ScopePicker value={scope} onChange={setScope} label={t("spam.senders.scope")} />}
            </Field>
          )}
          {type === "sender" ? (
            <Field label={t("spam.senders.kind")}>
              {(id) => (
                <Select id={id} value={kind} onChange={(event) => setKind(event.target.value as SenderKind | "auto")}>
                  <option value="auto">
                    {rule?.type === "sender" && value.trim() === rule.value
                      ? t("spam.rules.dialog.kindKeep", { kind: t(`spam.senders.kinds.${rule.kind}`) })
                      : t("spam.senders.kindAuto")}
                  </option>
                  {KINDS.map((option) => (
                    <option key={option} value={option}>
                      {t(`spam.senders.kinds.${option}`)}
                    </option>
                  ))}
                </Select>
              )}
            </Field>
          ) : (
            <Field
              label={t("spam.words.points")}
              hint={t("spam.rules.dialog.pointsHint", {
                points: formatNumber(defaultPoints, i18n.language),
                max: formatNumber(maxPoints, i18n.language),
              })}
              error={
                pointsInvalid
                  ? t("spam.rules.dialog.pointsInvalid", { max: formatNumber(maxPoints, i18n.language) })
                  : undefined
              }
            >
              {(id) => (
                <TextInput
                  id={id}
                  inputMode="decimal"
                  placeholder={formatNumber(defaultPoints, i18n.language)}
                  value={points}
                  onChange={(event) => setPoints(event.target.value)}
                />
              )}
            </Field>
          )}
        </div>

        <div className="grid gap-4 sm:grid-cols-2">
          <ExpiryField value={expiresAt} onChange={setExpiresAt} />
          <Field label={t("spam.senders.note")}>
            {(id) => (
              <TextInput
                id={id}
                maxLength={200}
                placeholder={t("spam.senders.notePlaceholder")}
                value={note}
                onChange={(event) => setNote(event.target.value)}
              />
            )}
          </Field>
        </div>

        {rule && (
          <p className="flex flex-wrap items-center gap-x-3 gap-y-1 rounded-control bg-canvas px-3 py-2 text-[12px] text-muted">
            <span className="inline-flex items-center gap-1">
              <Icon icon={ICONS.pattern} className="size-3" aria-hidden />
              {t("spam.rules.hits", { count: rule.hits })}
            </span>
            {rule.createdBy && (
              <span className="inline-flex items-center gap-1">
                <Icon icon={ICONS.account} className="size-3" aria-hidden />
                {t("spam.rules.createdBy", { name: rule.createdBy })}
              </span>
            )}
          </p>
        )}

        {warnings.length > 0 && (
          <div
            role="alert"
            className="flex gap-2 rounded-control bg-warning-tint px-3 py-2 text-[13px] text-warning-ink"
          >
            <Icon icon={ICONS.warning} className="mt-0.5 size-4 shrink-0" aria-hidden />
            <div className="flex flex-col gap-1">
              <p className="font-semibold">{t("spam.rules.check.warning")}</p>
              <ul className="flex flex-col gap-0.5">
                {warnings.map((finding, index) => (
                  <li key={index}>{findingText(finding, admin ? scope : "own", t)}</li>
                ))}
              </ul>
            </div>
          </div>
        )}

        {save.isError && (
          <p role="alert" className="rounded-control bg-danger-tint px-3 py-2 text-[13px] text-danger-ink">
            {errorText(save.error)}
          </p>
        )}
      </form>
    </Dialog>
  );
}
