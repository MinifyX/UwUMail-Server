import { Button, Card, ICONS, Icon, Tag } from "@uwusuite/design";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { LoadError, Loading } from "@/components/StatusViews";
import { PageHeader } from "@/components/ui/Page";
import { Notice } from "@/features/assist/parts";
import { useT } from "@/i18n";
import { api } from "@/lib/api";
import { useErrorText } from "@/lib/errors";
import { formatBytes, formatDateTime } from "@/lib/format";
import { Link } from "@/lib/router";
import { toast } from "@/state/toasts";
import { ApprovalStatusTag, approvalTitle } from "./AiAccessPage";
import {
  ACCOUNT_AI,
  activityKey,
  addressText,
  addressesOf,
  approvalsKey,
  text,
  timeOf,
  type Address,
  type AiApproval,
  type AiDecision,
} from "./model";

type T = ReturnType<typeof useT>["t"];

/** A label and what is behind it. Everything here is plain text: React never reads it as HTML. */
function Row({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="grid gap-1 border-b border-hairline py-2 last:border-b-0 sm:grid-cols-[9rem_1fr] sm:gap-4">
      <span className="text-[13px] text-muted">{label}</span>
      <span className="min-w-0 text-sm break-words">{children}</span>
    </div>
  );
}

function Addresses({ list }: { list: Address[] }) {
  const { t } = useT();
  return (
    <span className="flex flex-col gap-1">
      {list.map((address) => (
        <span key={address.email} className="flex flex-wrap items-center gap-1.5">
          <span className="break-all">{addressText(address)}</span>
          {address.known === true && <Tag tone="success">{t("ai.approval.known")}</Tag>}
          {address.known === false && <Tag tone="warning">{t("ai.approval.unknown")}</Tag>}
        </span>
      ))}
    </span>
  );
}

/** Long text written by others: as it is, line breaks kept, never as HTML. */
function PlainText({ value }: { value: string }) {
  return (
    <pre className="max-h-[28rem] overflow-auto rounded-control bg-canvas px-3 py-2 font-sans text-sm whitespace-pre-wrap">
      {value}
    </pre>
  );
}

function When({ value }: { value: unknown }) {
  const { i18n } = useT();
  const at = timeOf(value);
  return <>{at === null ? text(value) : formatDateTime(at, i18n.language)}</>;
}

function SendDetails({ details, t }: { details: Record<string, unknown>; t: T }) {
  const { i18n } = useT();
  const sendAs = text(details.sendAs);
  const attachments = Array.isArray(details.attachments) ? (details.attachments as Record<string, unknown>[]) : [];
  return (
    <>
      <Row label={t("ai.approval.from")}>
        <span className="flex flex-wrap items-center gap-1.5">
          {addressesOf(details.from).map(addressText).join(", ")}
          {sendAs && sendAs !== "self" && <Tag tone="warning">{t(`ai.approval.sendAs.${sendAs}`)}</Tag>}
        </span>
      </Row>
      {(["to", "cc", "bcc"] as const).map((field) => {
        const list = addressesOf(details[field]);
        return list.length > 0 ? (
          <Row key={field} label={t(`ai.approval.${field}`)}>
            <Addresses list={list} />
          </Row>
        ) : null;
      })}
      <Row label={t("ai.approval.subject")}>{text(details.subject) || t("ai.approval.noSubject")}</Row>
      <Row label={t("ai.approval.text")}>
        <PlainText value={text(details.text)} />
      </Row>
      {attachments.length > 0 && (
        <Row label={t("ai.approval.attachments")}>
          <ul className="flex flex-col gap-1">
            {attachments.map((attachment, index) => (
              <li key={index} className="flex flex-wrap items-center gap-2">
                <Icon icon={ICONS.attachment} className="size-4 text-muted" aria-hidden />
                <span className="break-all">{text(attachment.name) || t("ai.approval.unnamed")}</span>
                <span className="text-[12px] text-muted">
                  {text(attachment.type)}
                  {typeof attachment.size === "number" && ` · ${formatBytes(attachment.size, i18n.language)}`}
                </span>
              </li>
            ))}
          </ul>
        </Row>
      )}
    </>
  );
}

function DeleteDetails({ details, t }: { details: Record<string, unknown>; t: T }) {
  const emails = Array.isArray(details.emails) ? (details.emails as Record<string, unknown>[]) : [];
  return (
    <>
      {typeof details.count === "number" && <Row label={t("ai.approval.count")}>{details.count}</Row>}
      <Row label={t("ai.approval.emails")}>
        {emails.length === 0 ? (
          t("ai.approval.noEmails")
        ) : (
          <ul className="flex flex-col gap-2">
            {emails.map((email, index) => (
              <li key={text(email.id) || index} className="flex flex-col">
                <span className="font-semibold">{text(email.subject) || t("ai.approval.noSubject")}</span>
                <span className="text-[12px] text-muted">
                  {addressesOf(email.from).map(addressText).join(", ")}
                  {" · "}
                  <When value={email.receivedAt} />
                </span>
              </li>
            ))}
          </ul>
        )}
      </Row>
    </>
  );
}

function VacationDetails({ details, t }: { details: Record<string, unknown>; t: T }) {
  return (
    <>
      <Row label={t("ai.approval.vacationState")}>
        {details.isEnabled ? t("ai.approval.vacationOn") : t("ai.approval.vacationOff")}
      </Row>
      {details.fromDate != null && (
        <Row label={t("ai.approval.fromDate")}>
          <When value={details.fromDate} />
        </Row>
      )}
      {details.toDate != null && (
        <Row label={t("ai.approval.toDate")}>
          <When value={details.toDate} />
        </Row>
      )}
      <Row label={t("ai.approval.subject")}>{text(details.subject) || t("ai.approval.noSubject")}</Row>
      <Row label={t("ai.approval.text")}>
        <PlainText value={text(details.textBody)} />
      </Row>
    </>
  );
}

function EventDetails({ details, t }: { details: Record<string, unknown>; t: T }) {
  const attendees = addressesOf(details.attendees);
  const participation = text(details.participation);
  return (
    <>
      <Row label={t("ai.approval.title")}>{text(details.title) || t("ai.approval.noSubject")}</Row>
      <Row label={t("ai.approval.start")}>
        <When value={details.start} />
        {text(details.duration) && <span className="text-muted"> · {text(details.duration)}</span>}
      </Row>
      {attendees.length > 0 && (
        <Row label={t("ai.approval.attendees")}>
          <Addresses list={attendees} />
        </Row>
      )}
      {participation && <Row label={t("ai.approval.participation")}>{t(`ai.approval.answer.${participation}`)}</Row>}
      {text(details.note) && (
        <Row label={t("ai.approval.note")}>
          <PlainText value={text(details.note)} />
        </Row>
      )}
    </>
  );
}

function PrmDetails({ details, t }: { details: Record<string, unknown>; t: T }) {
  const entries = Array.isArray(details.entries) ? (details.entries as Record<string, unknown>[]) : [];
  return (
    <Row label={t("ai.approval.entries")}>
      <ul className="flex flex-col gap-3">
        {entries.map((entry, index) => (
          <li key={text(entry.id) || index} className="flex flex-col gap-1">
            <span className="font-semibold">
              {text(entry.contactName)}
              {text(entry.title) && ` · ${text(entry.title)}`}
            </span>
            {text(entry.kind) && <span className="text-[12px] text-muted">{text(entry.kind)}</span>}
            {text(entry.text) && <PlainText value={text(entry.text)} />}
          </li>
        ))}
      </ul>
    </Row>
  );
}

function Details({ approval }: { approval: AiApproval }) {
  const { t } = useT();
  const details = approval.details ?? {};
  switch (approval.kind) {
    case "send":
      return <SendDetails details={details} t={t} />;
    case "delete":
    case "emptyTrash":
      return <DeleteDetails details={details} t={t} />;
    case "vacation":
      return <VacationDetails details={details} t={t} />;
    case "invite":
    case "respond":
    case "cancel":
      return <EventDetails details={details} t={t} />;
    case "prmDelete":
      return <PrmDetails details={details} t={t} />;
    default:
      return <PlainText value={JSON.stringify(details, null, 2)} />;
  }
}

/** My account → AI access → one approval: exactly what will happen, with Send/Approve and Reject. */
export function ApprovalPage({ id }: { id: number }) {
  const { t, i18n } = useT();
  const errorText = useErrorText();
  const queryClient = useQueryClient();
  const key = [...approvalsKey, id];
  const query = useQuery({ queryKey: key, queryFn: () => api<AiApproval>(`${ACCOUNT_AI}/approvals/${id}`) });
  const decide = useMutation({
    mutationFn: (approve: boolean) =>
      api<AiDecision>(`${ACCOUNT_AI}/approvals/${id}`, { method: "POST", body: { approve } }),
    onSuccess: (result) => {
      if (result.approval) queryClient.setQueryData(key, result.approval);
      void queryClient.invalidateQueries({ queryKey: approvalsKey, exact: true });
      void queryClient.invalidateQueries({ queryKey: activityKey });
      toast(
        t(`ai.approval.result.${result.status}`),
        result.status === "approved" || result.status === "declined" ? "success" : "error",
      );
    },
    onError: (failure) => toast(errorText(failure), "error"),
  });

  if (query.isPending) return <Loading />;
  if (query.isError) return <LoadError error={query.error} onRetry={() => void query.refetch()} />;
  const approval = query.data;
  const pending = approval.status === "pending";
  const yes = approval.kind === "send" ? t("ai.approval.send") : t("ai.approval.approve");

  return (
    <div className="flex flex-col gap-5">
      <PageHeader
        eyebrow={
          <Link to="/account/ai" className="hover:underline">
            {t("ai.pageTitle")}
          </Link>
        }
        title={t("ai.approval.pageTitle", { name: approval.connection })}
        intro={t("ai.approval.intro")}
      />
      <Card
        title={<span className="break-words">{approvalTitle(approval, t)}</span>}
        aside={<ApprovalStatusTag approval={approval} />}
      >
        <div className="flex flex-col gap-4">
          <p className="text-[13px] text-muted">
            {t("ai.approval.asked", {
              name: approval.connection,
              time: formatDateTime(approval.createdAt, i18n.language),
            })}
            {pending && ` ${t("ai.approvals.expires", { time: formatDateTime(approval.expiresAt, i18n.language) })}`}
          </p>
          <Notice tone="info">{t("ai.approval.othersWrote")}</Notice>
          <div className="flex flex-col">
            <Details approval={approval} />
          </div>
          {approval.outcome && <Notice tone="warning">{t("ai.approval.outcome", { code: approval.outcome })}</Notice>}
          {approval.kind === "send" && pending && (
            <p className="text-[12px] text-muted">{t("ai.approval.undoWindow")}</p>
          )}
          {pending && (
            <div className="flex flex-wrap justify-end gap-2 border-t border-hairline pt-4">
              <Button
                variant="danger"
                icon={ICONS.close}
                busy={decide.isPending && decide.variables === false}
                disabled={decide.isPending}
                onClick={() => decide.mutate(false)}
              >
                {t("ai.approval.reject")}
              </Button>
              <Button
                variant="primary"
                icon={approval.kind === "send" ? ICONS.send : ICONS.done}
                busy={decide.isPending && decide.variables === true}
                disabled={decide.isPending}
                onClick={() => decide.mutate(true)}
              >
                {yes}
              </Button>
            </div>
          )}
        </div>
      </Card>
    </div>
  );
}
