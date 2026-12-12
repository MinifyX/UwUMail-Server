import { ICONS } from "@uwusuite/design";
import { ChartNoAxesColumn, MailWarning, MailX } from "lucide-react";
import { TabbedPage } from "@/components/ui/TabbedPage";
import { SendingPage } from "@/features/logs/SendingPage";
import { MicrosoftPage } from "@/features/microsoft/MicrosoftPage";
import { QueuePage } from "@/features/queue/QueuePage";
import { ReportsPage } from "@/features/reports/ReportsPage";
import { MailFlowPage } from "@/features/setup/SetupPage";
import { useT } from "@/i18n";
import type { Session } from "@/lib/api";

/** Server → Delivery: what waits to go out, what went out or bounced, whether the outside world can reach and trusts this server. */
export type DeliveryTab = "queue" | "log" | "dns" | "microsoft" | "reports";
export const DELIVERY_PATHS: Record<DeliveryTab, string> = {
  queue: "/admin/queue",
  log: "/admin/delivery/log",
  dns: "/admin/delivery/dns",
  microsoft: "/admin/delivery/microsoft",
  reports: "/admin/delivery/reports",
};
const KIND_ICONS = {
  queue: ICONS.send,
  log: MailX,
  dns: ICONS.mailFlow,
  microsoft: MailWarning,
  reports: ChartNoAxesColumn,
};
const INTROS: Record<DeliveryTab, string> = {
  queue: "queue.intro",
  log: "logs.sendingIntro",
  dns: "setup.page.intro",
  microsoft: "microsoft.intro",
  reports: "reports.intro",
};

export function DeliveryPage({ tab = "queue", session }: { tab?: DeliveryTab; session: Session }) {
  const { t } = useT();
  return (
    <TabbedPage<DeliveryTab>
      title={t("delivery.title")}
      intro={t(INTROS[tab])}
      label={t("delivery.tab")}
      value={tab}
      tabs={(Object.keys(DELIVERY_PATHS) as DeliveryTab[]).map((value) => ({
        value,
        to: DELIVERY_PATHS[value],
        icon: KIND_ICONS[value],
        label: t(`delivery.tabs.${value}`),
      }))}
    >
      {tab === "queue" && <QueuePage />}
      {tab === "log" && <SendingPage />}
      {tab === "dns" && <MailFlowPage session={session} />}
      {tab === "microsoft" && <MicrosoftPage />}
      {tab === "reports" && <ReportsPage />}
    </TabbedPage>
  );
}
