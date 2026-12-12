import { ICONS } from "@uwusuite/design";
import { TabbedPage } from "@/components/ui/TabbedPage";
import { DomainsPage } from "@/features/domains/DomainsPage";
import { MovesPage } from "@/features/moves/MovesPage";
import { useT } from "@/i18n";
import type { Session } from "@/lib/api";
import { PeoplePage } from "./PeoplePage";

/** Server → Accounts & domains: who has a mailbox here, for which domains, and moves from elsewhere. */
export type DirectoryTab = "people" | "domains" | "moves";
export const DIRECTORY_PATHS: Record<DirectoryTab, string> = {
  people: "/admin/people",
  domains: "/admin/domains",
  moves: "/admin/moves",
};
const KIND_ICONS = { people: ICONS.people, domains: ICONS.website, moves: ICONS.migrate };

export function DirectoryPage({ tab = "people", session }: { tab?: DirectoryTab; session: Session }) {
  const { t } = useT();
  return (
    <TabbedPage<DirectoryTab>
      title={t("directory.title")}
      intro={t(`${tab}.intro`)}
      label={t("directory.tab")}
      value={tab}
      tabs={(Object.keys(DIRECTORY_PATHS) as DirectoryTab[]).map((value) => ({
        value,
        to: DIRECTORY_PATHS[value],
        icon: KIND_ICONS[value],
        label: t(`${value}.title`),
      }))}
    >
      {tab === "people" && <PeoplePage session={session} />}
      {tab === "domains" && <DomainsPage />}
      {tab === "moves" && <MovesPage />}
    </TabbedPage>
  );
}
