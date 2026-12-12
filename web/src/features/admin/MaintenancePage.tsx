import { ICONS } from "@uwusuite/design";
import { TabbedPage } from "@/components/ui/TabbedPage";
import { BackupsPage } from "@/features/backups/BackupsPage";
import { UpdatesPage } from "@/features/updates/UpdatesPage";
import { useT } from "@/i18n";

/** Server → Maintenance: keeping the server up to date and its data safe. */
export type MaintenanceTab = "updates" | "backups";
export const MAINTENANCE_PATHS: Record<MaintenanceTab, string> = {
  updates: "/admin/updates",
  backups: "/admin/backups",
};
const KIND_ICONS = { updates: ICONS.updates, backups: ICONS.backup };

export function MaintenancePage({ tab = "updates" }: { tab?: MaintenanceTab }) {
  const { t } = useT();
  return (
    <TabbedPage<MaintenanceTab>
      title={t("maintenance.title")}
      intro={t(`${tab}.intro`)}
      label={t("maintenance.tab")}
      value={tab}
      tabs={(Object.keys(MAINTENANCE_PATHS) as MaintenanceTab[]).map((value) => ({
        value,
        to: MAINTENANCE_PATHS[value],
        icon: KIND_ICONS[value],
        label: t(`maintenance.tabs.${value}`),
      }))}
    >
      {tab === "updates" && <UpdatesPage />}
      {tab === "backups" && <BackupsPage />}
    </TabbedPage>
  );
}
