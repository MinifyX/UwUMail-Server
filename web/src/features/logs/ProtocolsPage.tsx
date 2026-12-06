import { ICONS } from "@uwusuite/design";
import { MailX, ScrollText } from "lucide-react";
import { TabbedPage } from "@/components/ui/TabbedPage";
import { LogPage } from "@/features/log/LogPage";
import { useT } from "@/i18n";
import { BlocksPage } from "./BlocksPage";
import { HoneypotPage } from "./HoneypotPage";
import { LogsPage } from "./LogsPage";
import { LokiCard } from "./LokiCard";
import { SendingPage } from "./SendingPage";

/** Server → Logs: the live server log, who changed what, who is blocked, and where the log is sent. */
export type ProtocolsTab = "live" | "changes" | "blocks" | "honeypot" | "sending" | "shipping";
export const PROTOCOLS_PATHS: Record<ProtocolsTab, string> = {
  live: "/admin/logs",
  changes: "/admin/logs/changes",
  blocks: "/admin/logs/blocks",
  honeypot: "/admin/logs/honeypot",
  sending: "/admin/logs/sending",
  shipping: "/admin/logs/shipping",
};
const KIND_ICONS = {
  live: ScrollText,
  changes: ICONS.history,
  blocks: ICONS.block,
  honeypot: ICONS.warning,
  sending: MailX,
  shipping: ICONS.send,
};
const INTROS: Record<ProtocolsTab, string> = {
  live: "logs.intro",
  changes: "log.intro",
  blocks: "logs.blocksIntro",
  honeypot: "logs.honeypotIntro",
  sending: "logs.sendingIntro",
  shipping: "logs.shippingIntro",
};

export function ProtocolsPage({ tab = "live" }: { tab?: ProtocolsTab }) {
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
      {tab === "live" && <LogsPage />}
      {tab === "changes" && <LogPage />}
      {tab === "blocks" && <BlocksPage />}
      {tab === "honeypot" && <HoneypotPage />}
      {tab === "sending" && <SendingPage />}
      {tab === "shipping" && <LokiCard />}
    </TabbedPage>
  );
}
