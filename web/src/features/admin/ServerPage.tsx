import { Button, ICONS, StatusDot, type StatusState } from "@uwusuite/design";
import { useQuery } from "@tanstack/react-query";
import { useState } from "react";
import { PageHeader } from "@/components/ui/Page";
import { useT } from "@/i18n";
import { CreatePersonDialog } from "@/features/people/CreatePersonDialog";
import { api, type HealthLevel, type Overview } from "@/lib/api";
import { AdminHome } from "./AdminHome";
import { useAlerts } from "./AlertsCard";
import { calmLevel } from "./calm";
import { useHealth } from "./HealthCard";

const DOTS: Record<HealthLevel, StatusState> = {
  ok: "online",
  unknown: "offline",
  warning: "error",
  problem: "danger",
};

/**
 * Under the big title: how the server is doing as a dot and in words, its name and version. The
 * same light as the simple view, from the same queries, so both views agree.
 */
function StatusLine() {
  const { t } = useT();
  const health = useHealth();
  const alerts = useAlerts();
  const overview = useQuery({
    queryKey: ["admin", "overview"],
    queryFn: () => api<Overview>("/api/admin/overview"),
    refetchInterval: 30_000,
  });
  const level = calmLevel(health.data, alerts.data);
  const server = overview.data?.server;
  return (
    <span className="flex flex-wrap items-center gap-x-2 gap-y-0.5" aria-live="polite">
      <StatusDot state={DOTS[level]} />
      <span className="font-semibold text-ink">{t(`adminView.headline.${level}`)}</span>
      {server && (
        <>
          <span aria-hidden>·</span>
          <span className="font-mono text-[13px]">{server.hostname}</span>
          <span aria-hidden>·</span>
          <span>{t("admin.versionShort", { version: server.version })}</span>
        </>
      )}
    </span>
  );
}

/** Server → Overview: how the server is doing at a glance; everything else has its own place in the menu. */
export function ServerPage() {
  const { t } = useT();
  const [creating, setCreating] = useState(false);
  return (
    <div className="flex flex-col gap-5">
      <PageHeader
        title={t("admin.title")}
        large
        intro={<StatusLine />}
        actions={
          <Button variant="primary" icon={ICONS.addContact} onClick={() => setCreating(true)}>
            {t("people.add")}
          </Button>
        }
      />
      <AdminHome />
      <CreatePersonDialog open={creating} onClose={() => setCreating(false)} />
    </div>
  );
}
