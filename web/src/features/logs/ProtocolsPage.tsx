import { ICONS } from "@uwusuite/design";
import { ScrollText } from "lucide-react";
import { TabbedPage } from "@/components/ui/TabbedPage";
import { LogPage } from "@/features/log/LogPage";
import { MetricsCard } from "@/features/stats/MetricsCard";
import { StatsPage } from "@/features/stats/StatsPage";
import { useT } from "@/i18n";
import { LogsPage } from "./LogsPage";
import { LokiCard } from "./LokiCard";

/** Server → Monitoring: the numbers, the live server log, who changed what, and where all of it is sent. */
export type ProtocolsTab = "stats" | "live" | "changes" | "export";
export const PROTOCOLS_PATHS: Record<ProtocolsTab, string> = {
  stats: "/admin/stats",
  live: "/admin/logs",
  changes: "/admin/logs/changes",
  export: "/admin/logs/export",
};
const KIND_ICONS = {
  stats: ICONS.stats,
  live: ScrollText,
  changes: ICONS.history,
  export: ICONS.export,
};
const INTROS: Record<ProtocolsTab, string> = {
  stats: "stats.intro",
  live: "logs.intro",
  changes: "log.intro",
  export: "logs.exportIntro",
};

export function ProtocolsPage({ tab = "stats" }: { tab?: ProtocolsTab }) {
  const { t } = useT();
  return (
    <TabbedPage<ProtocolsTab>
      title={t("logs.title")}
      intro={t(INTROS[tab])}
      label={t("logs.tab")}
      value={tab}
      tabs={(Object.keys(PROTOCOLS_PATHS) as ProtocolsTab[]).map((value) => ({
        value,
        to: PROTOCOLS_PATHS[value],
        icon: KIND_ICONS[value],
        label: t(`logs.tabs.${value}`),
      }))}
    >
      {tab === "stats" && <StatsPage />}
      {tab === "live" && <LogsPage />}
      {tab === "changes" && <LogPage />}
      {tab === "export" && (
        <div className="flex flex-col gap-5">
          <MetricsCard />
          <LokiCard />
        </div>
      )}
    </TabbedPage>
  );
}
