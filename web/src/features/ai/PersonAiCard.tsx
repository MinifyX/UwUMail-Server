import { Button, Card, Dialog, ICONS, Tag, Toggle } from "@uwusuite/design";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { LoadError, Loading } from "@/components/StatusViews";
import { useUpdatePerson } from "@/features/people/queries";
import { useT } from "@/i18n";
import { api, type Person } from "@/lib/api";
import { useErrorText } from "@/lib/errors";
import { formatDate, formatNumber, formatRelative } from "@/lib/format";
import { toast } from "@/state/toasts";
import { personAiKey, type AdminAiAccount } from "./model";

const DAY = 86_400;

/**
 * The person page: the admin's switch for AI assistants on this account, its connections with
 * Disconnect, and how many calls they made per day. Never what the calls were.
 */
export function PersonAiCard({ person }: { person: Person }) {
  const { t, i18n } = useT();
  const language = i18n.language;
  const errorText = useErrorText();
  const queryClient = useQueryClient();
  const path = `/api/admin/people/${encodeURIComponent(person.login)}/ai`;
  const query = useQuery({ queryKey: personAiKey(person.login), queryFn: () => api<AdminAiAccount>(path) });
  const refresh = () => void queryClient.invalidateQueries({ queryKey: personAiKey(person.login) });
  const update = useUpdatePerson(person.login, (changes) =>
    t(changes.mcpBlocked ? "ai.person.blocked" : "ai.person.allowed"),
  );
  const [ending, setEnding] = useState<AdminAiAccount["connections"][number] | null>(null);
  const disconnect = useMutation({
    mutationFn: (id: number) => api<void>(`${path}/connections/${id}`, { method: "DELETE" }),
    onSuccess: () => {
      refresh();
      toast(t("ai.connections.disconnected", { name: ending?.name ?? "" }), "success");
      setEnding(null);
    },
    onError: (failure) => toast(errorText(failure), "error"),
  });

  if (query.isPending) return <Loading />;
  if (query.isError) return <LoadError error={query.error} onRetry={() => void query.refetch()} />;
  const view = query.data;
  if (!view.available) return null;
  const total = view.callsPerDay.reduce((sum, day) => sum + day.calls, 0);
  const most = Math.max(1, ...view.callsPerDay.map((day) => day.calls));
  const state = !view.serverEnabled
    ? t("ai.person.serverOff")
    : view.enabled
      ? t("ai.person.personOn")
      : t("ai.person.personOff");

  return (
    <Card title={t("ai.person.title")}>
      <div className="flex flex-col gap-4">
        <Toggle
          checked={!view.adminBlocked}
          disabled={update.isPending}
          onChange={(on) => update.mutate({ mcpBlocked: !on }, { onSuccess: refresh })}
          label={t("ai.person.switch")}
          description={state}
        />
        <div className="border-t border-hairline pt-4">
          <p className="mb-2 text-[13px] font-semibold text-muted">{t("ai.connections.title")}</p>
          {view.connections.length === 0 ? (
            <p className="text-sm text-muted">{t("ai.connections.none")}</p>
          ) : (
            <ul className="flex flex-col">
              {view.connections.map((connection) => (
                <li
                  key={connection.id}
                  className="flex flex-wrap items-center gap-2 border-b border-hairline py-2 last:border-b-0"
                >
                  <span className="min-w-0 flex-1 basis-56">
                    <span className="flex items-center gap-1.5">
                      <span className="truncate text-sm font-semibold">{connection.name}</span>
                      <Tag tone="neutral">{t(`ai.connections.kind.${connection.kind}`)}</Tag>
                    </span>
                    {connection.clientName && (
                      <span className="block text-[12px] text-muted">
                        {t("ai.connections.clientName", { name: connection.clientName })}
                      </span>
                    )}
                    <span className="block text-[12px] text-muted">
                      {t("ai.connections.created", { date: formatDate(connection.createdAt, language) })}
                      {" · "}
                      {connection.lastUsedAt
                        ? t("ai.connections.lastUsed", { time: formatRelative(connection.lastUsedAt, language) })
                        : t("ai.connections.neverUsed")}
                    </span>
                  </span>
                  <Button size="sm" variant="danger" icon={ICONS.disconnect} onClick={() => setEnding(connection)}>
                    {t("ai.connections.disconnect")}
                  </Button>
                </li>
              ))}
            </ul>
          )}
        </div>
        <div className="border-t border-hairline pt-4">
          <p className="mb-2 text-[13px] font-semibold text-muted">
            {t("ai.person.calls", { count: total, total: formatNumber(total, language) })}
          </p>
          {view.callsPerDay.length > 0 && (
            <ul className="flex flex-col gap-1" aria-label={t("ai.person.callsPerDay")}>
              {view.callsPerDay.map((day) => (
                <li key={day.day} className="flex items-center gap-2 text-[12px]">
                  <span className="w-24 shrink-0 whitespace-nowrap text-muted tabular-nums">
                    {formatDate(day.day * DAY, language, { day: "numeric", month: "short" })}
                  </span>
                  <span className="h-2 rounded-full bg-accent" style={{ width: `${(day.calls / most) * 60}%` }} />
                  <span className="tabular-nums">{formatNumber(day.calls, language)}</span>
                </li>
              ))}
            </ul>
          )}
          <p className="mt-2 text-[12px] text-muted">{t("ai.person.noActivity")}</p>
        </div>
      </div>

      <Dialog
        open={ending !== null}
        onClose={() => setEnding(null)}
        title={t("ai.connections.disconnectTitle", { name: ending?.name ?? "" })}
        width="sm"
        tone="warning"
      >
        <div className="flex flex-col gap-4 px-6 pt-1 pb-6">
          <p className="text-sm text-muted">{t("ai.person.disconnectBody")}</p>
          <div className="flex justify-end gap-2">
            <Button onClick={() => setEnding(null)}>{t("common.cancel")}</Button>
            <Button
              variant="danger"
              icon={ICONS.disconnect}
              busy={disconnect.isPending}
              onClick={() => ending && disconnect.mutate(ending.id)}
            >
              {t("ai.connections.disconnect")}
            </Button>
          </div>
        </div>
      </Dialog>
    </Card>
  );
}
