import { Card, ICONS } from "@uwusuite/design";
import { TabbedPage } from "@/components/ui/TabbedPage";
import { AlertMailChoice } from "@/features/admin/AlertsCard";
import { AdminMcpCard } from "@/features/ai/AdminMcpCard";
import { AdminAssistPage } from "@/features/assist/AdminAssistPage";
import { PublicPicturesCard } from "@/features/pictures/PictureCard";
import { GatewayPanel } from "@/features/setup/GatewayBits";
import { VpnPage } from "@/features/vpn/VpnPage";
import { useT } from "@/i18n";
import type { Session } from "@/lib/api";
import { BrandingPage } from "./BrandingPage";
import { SettingsPage, type SettingsTab } from "./SettingsPage";

/** Server → Settings: everything that holds for the whole server, the network included. */
export type AdminSettingsTab = SettingsTab | "branding" | "assist" | "vpn";
export const SETTINGS_PATHS: Record<AdminSettingsTab, string> = {
  general: "/admin/settings",
  mail: "/admin/settings/mail",
  apps: "/admin/settings/apps",
  extras: "/admin/settings/extras",
  branding: "/admin/settings/branding",
  assist: "/admin/settings/assist",
  vpn: "/admin/settings/vpn",
};
const KIND_ICONS = {
  general: ICONS.adjust,
  mail: ICONS.send,
  apps: ICONS.app,
  extras: ICONS.parcel,
  branding: ICONS.appearance,
  assist: ICONS.ai,
  vpn: ICONS.vpn,
};
const INTROS: Record<AdminSettingsTab, string> = {
  general: "settings.intro",
  mail: "settings.mailIntro",
  apps: "settings.appsIntro",
  extras: "settings.extrasIntro",
  branding: "branding.intro",
  assist: "assist.admin.intro",
  vpn: "vpn.intro",
};

export function AdminSettingsPage({ tab = "general", session }: { tab?: AdminSettingsTab; session: Session }) {
  const { t } = useT();
  return (
    <TabbedPage<AdminSettingsTab>
      title={t("settings.title")}
      intro={t(INTROS[tab])}
      label={t("settings.tab")}
      value={tab}
      tabs={(Object.keys(SETTINGS_PATHS) as AdminSettingsTab[]).map((value) => ({
        value,
        to: SETTINGS_PATHS[value],
        icon: KIND_ICONS[value],
        label: t(`settings.tabs.${value}`),
      }))}
    >
      {tab === "vpn" ? (
        <div className="flex flex-col gap-5">
          <VpnPage />
          <Card title={t("setup.gateway.title")}>
            <GatewayPanel hostname={session.server.hostname} explain={false} />
          </Card>
        </div>
      ) : tab === "assist" ? (
        <div className="flex flex-col gap-5">
          <AdminAssistPage />
          <AdminMcpCard />
        </div>
      ) : tab === "branding" ? (
        <BrandingPage />
      ) : tab === "general" ? (
        <div className="flex flex-col gap-5">
          <SettingsPage tab={tab} />
          <Card title={t("alerts.mail.title")}>
            <AlertMailChoice />
          </Card>
          <PublicPicturesCard />
        </div>
      ) : (
        <SettingsPage tab={tab} />
      )}
    </TabbedPage>
  );
}
