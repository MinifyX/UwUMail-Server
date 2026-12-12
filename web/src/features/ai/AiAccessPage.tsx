import { Button, Card, Dialog, ICONS, Icon, Select, Tag, Toggle } from "@uwusuite/design";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { LoadError, Loading } from "@/components/StatusViews";
import { CopyButton, PageHeader } from "@/components/ui/Page";
import { Notice } from "@/features/assist/parts";
import { usePasswordConfirmation } from "@/features/security/ConfirmPassword";
import { useT } from "@/i18n";
import { api } from "@/lib/api";
import { useErrorText } from "@/lib/errors";
import { formatDate, formatDateTime, formatRelative } from "@/lib/format";
import { Link } from "@/lib/router";
import { toast } from "@/state/toasts";
import { ConnectionDialog } from "./ConnectionDialog";
import {
  ACCOUNT_AI,
  activityKey,
  aiKey,
  approvalsKey,
  byConversation,
  connectionsKey,
  type AiActivity,
  type AiApproval,
  type AiConnection,
  type AiView,
  type UndoResult,
  type UndoSessionResult,
} from "./model";

function SwitchCard({ view }: { view: AiView }) {
  const { t } = useT();
  const errorText = useErrorText();
  const queryClient = useQueryClient();
  const save = useMutation({
    mutationFn: (enabled: boolean) => api<AiView>(ACCOUNT_AI, { method: "PUT", body: { enabled } }),
    onSuccess: (next) => {
      queryClient.setQueryData(aiKey, next);
      toast(t(next.enabled ? "ai.switch.on" : "ai.switch.off"), "success");
    },
    onError: (failure) => toast(errorText(failure), "error"),
  });
  return (
    <Card title={t("ai.switch.title")}>
      <div className="flex flex-col gap-4">
        <div className="flex flex-col gap-2 text-[13px] text-muted">
          <p>{t("ai.switch.what")}</p>
          <p>{t("ai.switch.limits")}</p>
          <p>{t("ai.switch.yes")}</p>
        </div>
        {!view.available ? (
          <Notice tone="info">{t("ai.switch.unavailable")}</Notice>
        ) : (
          <Toggle
            checked={view.enabled}
            disabled={save.isPending}
            onChange={(on) => save.mutate(on)}
            label={t("ai.switch.label")}
            description={t("ai.switch.hint")}
          />
        )}
        {view.available && !view.serverEnabled && <Notice tone="warning">{t("ai.switch.serverOff")}</Notice>}
        {view.available && view.adminBlocked && <Notice tone="warning">{t("ai.switch.blocked")}</Notice>}
      </div>
    </Card>
  );
}

function HowToConnect({ view }: { view: AiView }) {
  const { t } = useT();
  const header = "Authorization: Bearer uwu_mcp_…";
  const code = (value: string) => (
    <code className="block rounded-control bg-canvas px-3 py-2 font-mono text-[12px] break-all select-all">
      {value}
    </code>
  );
  return (
    <Card title={t("ai.connect.title")}>
      <div className="flex flex-col gap-4 text-[13px]">
        <div className="flex items-center gap-2">
          <span className="text-muted">{t("ai.connect.address")}</span>
          <code className="font-mono text-sm break-all">{view.endpoint}</code>
          <CopyButton value={view.endpoint} />
        </div>
        <div className="flex flex-col gap-1.5">
          <p className="font-semibold">{t("ai.connect.tokenTitle")}</p>
          <p className="text-muted">{t("ai.connect.tokenSteps")}</p>
          {code(header)}
        </div>
        <div className="flex flex-col gap-1.5">
          <p className="font-semibold">{t("ai.connect.claudeCodeTitle")}</p>
          <p className="text-muted">{t("ai.connect.claudeCodeSteps")}</p>
          {code(`claude mcp add --transport http uwumail ${view.endpoint} --header "${header}"`)}
        </div>
        <div className="flex flex-col gap-1.5">
          <p className="font-semibold">{t("ai.connect.desktopTitle")}</p>
          <p className="text-muted">{t("ai.connect.desktopSteps")}</p>
          {code(
            JSON.stringify(
              {
                mcpServers: {
                  uwumail: {
                    command: "npx",
                    args: ["mcp-remote", view.endpoint, "--header", "Authorization: Bearer ${UWUMAIL_TOKEN}"],
                    env: { UWUMAIL_TOKEN: "uwu_mcp_…" },
                  },
                },
              },
              null,
              1,
            ),
          )}
        </div>
        <div className="flex flex-col gap-1.5">
          <p className="font-semibold">{t("ai.connect.webTitle")}</p>
          <p className="text-muted">{t("ai.connect.webSteps")}</p>
        </div>
      </div>
    </Card>
  );
}

function scopeShort(scope: string, t: ReturnType<typeof useT>["t"]) {
  return t(`ai.scopes.${scope.replace(/^mcp:/, "").replace(".", "_")}`);
}

function ConnectionRow({
  connection,
  view,
  onEdit,
  onDisconnect,
}: {
  connection: AiConnection;
  view: AiView;
  onEdit: () => void;
  onDisconnect: () => void;
}) {
  const { t, i18n } = useT();
  const language = i18n.language;
  const hidden = view.folders.filter((folder) => connection.folders.hidden.includes(folder.id)).map((f) => f.name);
  const shared = view.shared.map((owner) => {
    const access = connection.shared[String(owner.ownerId)] ?? "same";
    return `${owner.login}: ${t(`ai.shared.${access}`)}`;
  });
  return (
    <li className="flex flex-wrap items-start gap-3 border-b border-hairline py-3 last:border-b-0">
      <Icon icon={ICONS.bot} className="mt-0.5 size-4 shrink-0 text-muted" aria-hidden />
      <span className="flex min-w-0 flex-1 basis-60 flex-col gap-1">
        <span className="flex flex-wrap items-center gap-1.5">
          <span className="truncate text-sm font-semibold">{connection.name}</span>
          <Tag tone="neutral">{t(`ai.connections.kind.${connection.kind}`)}</Tag>
        </span>
        {connection.clientName && (
          <span className="text-[12px] text-muted">
            {t("ai.connections.clientName", { name: connection.clientName })}
          </span>
        )}
        <span className="flex flex-wrap gap-1">
          {connection.scopes.map((scope) => (
            <span
              key={scope}
              className="rounded-full bg-accent-tint px-2 text-[11px] leading-5 font-semibold text-accent-ink"
            >
              {scopeShort(scope, t)}
            </span>
          ))}
        </span>
        <span className="text-[12px] text-muted">
          {hidden.length > 0
            ? t("ai.connections.hiddenFolders", { list: hidden.join(", ") })
            : t("ai.connections.allFolders")}
        </span>
        {shared.length > 0 && (
          <span className="text-[12px] text-muted">{t("ai.connections.sharedList", { list: shared.join(" · ") })}</span>
        )}
        <span className="text-[12px] text-muted">
          {t("ai.connections.created", { date: formatDate(connection.createdAt, language) })}
          {" · "}
          {connection.lastUsedAt
            ? t("ai.connections.lastUsed", { time: formatRelative(connection.lastUsedAt, language) })
            : t("ai.connections.neverUsed")}
          {" · "}
          {t("ai.connections.endsOn", { date: formatDate(connection.endsAt, language) })}
        </span>
      </span>
      <span className="flex gap-2">
        <Button size="sm" icon={ICONS.edit} onClick={onEdit}>
          {t("ai.connections.edit")}
        </Button>
        <Button size="sm" variant="danger" icon={ICONS.disconnect} onClick={onDisconnect}>
          {t("ai.connections.disconnect")}
        </Button>
      </span>
    </li>
  );
}

function ConnectionsCard({ view }: { view: AiView }) {
  const { t } = useT();
  const errorText = useErrorText();
  const queryClient = useQueryClient();
  const { confirmed, dialog } = usePasswordConfirmation();
  const list = useQuery({ queryKey: connectionsKey, queryFn: () => api<AiConnection[]>(`${ACCOUNT_AI}/connections`) });
  const [editing, setEditing] = useState<AiConnection | null>(null);
  const [creating, setCreating] = useState(false);
  const [ending, setEnding] = useState<AiConnection | null>(null);
  const disconnect = useMutation({
    mutationFn: (connection: AiConnection) =>
      api<void>(`${ACCOUNT_AI}/connections/${connection.id}`, { method: "DELETE" }),
    onSuccess: (_, connection) => {
      void queryClient.invalidateQueries({ queryKey: connectionsKey });
      void queryClient.invalidateQueries({ queryKey: approvalsKey });
      toast(t("ai.connections.disconnected", { name: connection.name }), "success");
      setEnding(null);
    },
    onError: (failure) => toast(errorText(failure), "error"),
  });
  const connections = list.data ?? [];
  const full = connections.length >= view.maxConnections;

  return (
    <Card
      title={t("ai.connections.title")}
      aside={
        <Button size="sm" icon={ICONS.add} disabled={!view.allowed || full} onClick={() => setCreating(true)}>
          {t("ai.connections.new")}
        </Button>
      }
    >
      <div className="flex flex-col gap-3">
        <p className="text-[13px] text-muted">
          {t("ai.connections.intro", { days: view.connectionIdleDays, count: view.maxConnections })}
        </p>
        {list.isPending ? (
          <Loading />
        ) : list.isError ? (
          <LoadError error={list.error} onRetry={() => void list.refetch()} />
        ) : connections.length === 0 ? (
          <p className="text-sm text-muted">{t("ai.connections.none")}</p>
        ) : (
          <ul className="flex flex-col">
            {connections.map((connection) => (
              <ConnectionRow
                key={connection.id}
                connection={connection}
                view={view}
                onEdit={() => setEditing(connection)}
                onDisconnect={() => setEnding(connection)}
              />
            ))}
          </ul>
        )}
      </div>

      <ConnectionDialog
        key={editing?.id ?? "new"}
        view={view}
        open={creating || editing !== null}
        connection={editing}
        confirmed={confirmed}
        onClose={() => {
          setCreating(false);
          setEditing(null);
        }}
      />
      {dialog}

      <Dialog
        open={ending !== null}
        onClose={() => setEnding(null)}
        title={t("ai.connections.disconnectTitle", { name: ending?.name ?? "" })}
        width="sm"
        tone="warning"
      >
        <div className="flex flex-col gap-4 px-6 pt-1 pb-6">
          <p className="text-sm text-muted">{t("ai.connections.disconnectBody")}</p>
          <div className="flex justify-end gap-2">
            <Button onClick={() => setEnding(null)}>{t("common.cancel")}</Button>
            <Button
              variant="danger"
              icon={ICONS.disconnect}
              busy={disconnect.isPending}
              onClick={() => ending && disconnect.mutate(ending)}
            >
              {t("ai.connections.disconnect")}
            </Button>
          </div>
        </div>
      </Dialog>
    </Card>
  );
}

const STATUS_TONES = {
  pending: "pink",
  approved: "success",
  declined: "neutral",
  expired: "neutral",
  changed: "warning",
  failed: "danger",
} as const;

export function ApprovalStatusTag({ approval }: { approval: AiApproval }) {
  const { t } = useT();
  return <Tag tone={STATUS_TONES[approval.status] ?? "neutral"}>{t(`ai.approvals.status.${approval.status}`)}</Tag>;
}

/** One line for an approval: who asks for what. Only the server's own summary or plain words. */
export function approvalTitle(approval: AiApproval, t: ReturnType<typeof useT>["t"]): string {
  const summary = approval.details.summary;
  return typeof summary === "string" && summary
    ? summary
    : t(`ai.approvals.kind.${approval.kind}`, { name: approval.connection });
}

function ApprovalsCard() {
  const { t, i18n } = useT();
  const list = useQuery({ queryKey: approvalsKey, queryFn: () => api<AiApproval[]>(`${ACCOUNT_AI}/approvals`) });
  const [showRecent, setShowRecent] = useState(false);
  if (list.isPending) return <Loading />;
  if (list.isError) return <LoadError error={list.error} onRetry={() => void list.refetch()} />;
  const pending = list.data.filter((approval) => approval.status === "pending");
  const recent = list.data.filter((approval) => approval.status !== "pending");
  const row = (approval: AiApproval) => (
    <li key={approval.id} className="flex flex-wrap items-center gap-2 border-b border-hairline py-2.5 last:border-b-0">
      <span className="min-w-0 flex-1 basis-60">
        <span className="block text-sm font-semibold break-words">{approvalTitle(approval, t)}</span>
        <span className="block text-[12px] text-muted">
          {approval.connection} · {formatDateTime(approval.createdAt, i18n.language)}
          {approval.status === "pending" &&
            ` · ${t("ai.approvals.expires", { time: formatDateTime(approval.expiresAt, i18n.language) })}`}
        </span>
      </span>
      <ApprovalStatusTag approval={approval} />
      <Link
        to={`/account/ai/approvals/${approval.id}`}
        className="text-[13px] font-semibold text-accent-ink underline-offset-2 hover:underline"
      >
        {approval.status === "pending" ? t("ai.approvals.look") : t("ai.approvals.details")}
      </Link>
    </li>
  );
  return (
    <Card title={t("ai.approvals.title")}>
      <div className="flex flex-col gap-3">
        {pending.length === 0 ? (
          <p className="text-sm text-muted">{t("ai.approvals.none")}</p>
        ) : (
          <ul className="flex flex-col">{pending.map(row)}</ul>
        )}
        {recent.length > 0 && (
          <div>
            <Button size="sm" variant="ghost" onClick={() => setShowRecent(!showRecent)}>
              {showRecent ? t("ai.approvals.hideRecent") : t("ai.approvals.showRecent", { count: recent.length })}
            </Button>
            {showRecent && <ul className="mt-2 flex flex-col">{recent.map(row)}</ul>}
          </div>
        )}
      </div>
    </Card>
  );
}

function resultText(entry: AiActivity, t: ReturnType<typeof useT>["t"]): string {
  if (entry.result === "ok" || entry.result === "pending") return t(`ai.activity.result.${entry.result}`);
  return t("ai.activity.result.error", { code: entry.result });
}

/** What came of an undo, as a sentence. */
function undoText(result: string, t: ReturnType<typeof useT>["t"]): string {
  const known = ["undone", "changed", "gone", "not_undoable", "expired", "already_undone"];
  return known.includes(result) ? t(`ai.activity.undoResult.${result}`) : t("ai.activity.undoResult.other");
}

function ActivityCard({ connections }: { connections: AiConnection[] }) {
  const { t, i18n } = useT();
  const errorText = useErrorText();
  const queryClient = useQueryClient();
  const [connection, setConnection] = useState("");
  const query = useQuery({
    queryKey: [...activityKey, connection],
    queryFn: () =>
      api<AiActivity[]>(`${ACCOUNT_AI}/activity?limit=500${connection ? `&connection=${connection}` : ""}`),
  });
  const refresh = () => void queryClient.invalidateQueries({ queryKey: activityKey });
  const undo = useMutation({
    mutationFn: (id: number) => api<UndoResult>(`${ACCOUNT_AI}/activity/${id}/undo`, { method: "POST", body: {} }),
    onSuccess: (result) => {
      refresh();
      toast(undoText(result.result, t), result.undone ? "success" : "error");
    },
    onError: (failure) => toast(errorText(failure), "error"),
  });
  const undoSession = useMutation({
    mutationFn: (session: string) =>
      api<UndoSessionResult>(`${ACCOUNT_AI}/activity/undo-session`, { method: "POST", body: { session } }),
    onSuccess: (result) => {
      refresh();
      const left = result.results.length - result.undone;
      toast(
        left > 0
          ? t("ai.activity.sessionPartly", { count: result.undone, left })
          : t("ai.activity.sessionUndone", { count: result.undone }),
        left > 0 ? "error" : "success",
      );
    },
    onError: (failure) => toast(errorText(failure), "error"),
  });

  return (
    <Card
      title={t("ai.activity.title")}
      aside={
        connections.length > 1 ? (
          <Select
            aria-label={t("ai.activity.connection")}
            value={connection}
            onChange={(event) => setConnection(event.target.value)}
          >
            <option value="">{t("ai.activity.allConnections")}</option>
            {connections.map((c) => (
              <option key={c.id} value={c.id}>
                {c.name}
              </option>
            ))}
          </Select>
        ) : undefined
      }
    >
      <p className="mb-3 text-[13px] text-muted">{t("ai.activity.intro")}</p>
      {query.isPending ? (
        <Loading />
      ) : query.isError ? (
        <LoadError error={query.error} onRetry={() => void query.refetch()} />
      ) : query.data.length === 0 ? (
        <p className="text-sm text-muted">{t("ai.activity.none")}</p>
      ) : (
        <div className="flex flex-col gap-4">
          {byConversation(query.data).map((group) => {
            const undoable = group.entries.some((entry) => entry.undoable);
            const last = group.entries[group.entries.length - 1]!;
            return (
              <section key={group.session} className="rounded-control border border-hairline">
                <header className="flex flex-wrap items-center gap-2 border-b border-hairline px-3 py-2">
                  <span className="min-w-0 flex-1 text-[13px]">
                    <span className="font-semibold">{group.connection}</span>
                    <span className="text-muted">
                      {" · "}
                      {t("ai.activity.conversation", { time: formatDateTime(last.at, i18n.language) })}
                    </span>
                  </span>
                  {undoable && (
                    <Button
                      size="sm"
                      icon={ICONS.undo}
                      busy={undoSession.isPending && undoSession.variables === group.session}
                      onClick={() => {
                        if (window.confirm(t("ai.activity.undoSessionConfirm"))) undoSession.mutate(group.session);
                      }}
                    >
                      {t("ai.activity.undoSession")}
                    </Button>
                  )}
                </header>
                <ul className="flex flex-col px-3">
                  {group.entries.map((entry) => (
                    <li
                      key={entry.id}
                      className="flex flex-wrap items-center gap-2 border-b border-hairline py-2 text-[13px] last:border-b-0"
                    >
                      <span className="w-14 shrink-0 text-muted tabular-nums">
                        {new Date(entry.at * 1000).toLocaleTimeString(i18n.language, {
                          hour: "2-digit",
                          minute: "2-digit",
                        })}
                      </span>
                      <code className="font-mono text-[12px]">{entry.tool}</code>
                      {entry.ids.length > 0 && (
                        <span className="text-[12px] text-muted">
                          {t("ai.activity.ids", { count: entry.ids.length })}
                        </span>
                      )}
                      <span className="text-[12px] text-muted">{resultText(entry, t)}</span>
                      {entry.locked && <Tag tone="warning">{t("ai.activity.locked")}</Tag>}
                      {entry.undoneAt && (
                        <Tag tone="neutral">
                          {entry.undoNote ? undoText(entry.undoNote, t) : t("ai.activity.undone")}
                        </Tag>
                      )}
                      <span className="flex-1" />
                      {entry.undoable && (
                        <Button
                          size="sm"
                          variant="ghost"
                          icon={ICONS.undo}
                          busy={undo.isPending && undo.variables === entry.id}
                          onClick={() => undo.mutate(entry.id)}
                        >
                          {t("ai.activity.undo")}
                        </Button>
                      )}
                    </li>
                  ))}
                </ul>
              </section>
            );
          })}
        </div>
      )}
    </Card>
  );
}

/** My account → AI access: the switch, connections, approvals, activity and how to connect. */
export function AiAccessPage() {
  const { t } = useT();
  const view = useQuery({ queryKey: aiKey, queryFn: () => api<AiView>(ACCOUNT_AI) });
  const connections = useQuery({
    queryKey: connectionsKey,
    queryFn: () => api<AiConnection[]>(`${ACCOUNT_AI}/connections`),
  });
  if (view.isPending) return <Loading />;
  if (view.isError) return <LoadError error={view.error} onRetry={() => void view.refetch()} />;
  return (
    <div className="flex flex-col gap-5">
      <PageHeader
        title={
          <span className="flex items-center gap-2">
            <Icon icon={ICONS.bot} className="size-5 text-muted" aria-hidden />
            {t("ai.pageTitle")}
          </span>
        }
        intro={t("ai.intro")}
      />
      <SwitchCard view={view.data} />
      {view.data.available && (
        <>
          <ApprovalsCard />
          <ConnectionsCard view={view.data} />
          <ActivityCard connections={connections.data ?? []} />
          <HowToConnect view={view.data} />
        </>
      )}
    </div>
  );
}
