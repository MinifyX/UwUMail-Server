import { ICONS } from "@uwusuite/design";
import { TabbedPage } from "@/components/ui/TabbedPage";
import { BlocksPage } from "@/features/logs/BlocksPage";
import { HoneypotPage } from "@/features/logs/HoneypotPage";
import { LoginSettingsPage } from "@/features/settings/LoginSettingsPage";
import { UwuauthPage } from "@/features/uwuauth/UwuauthPage";
import { useT } from "@/i18n";

/** Server → Security: who is blocked, who walked into a trap, and how people sign in. */
export type ServerSecurityTab = "blocks" | "honeypot" | "login" | "uwuauth";
export const SECURITY_PATHS: Record<ServerSecurityTab, string> = {
  blocks: "/admin/security",
  honeypot: "/admin/security/honeypot",
  login: "/admin/security/login",
  uwuauth: "/admin/security/uwuauth",
};
const KIND_ICONS = {
  blocks: ICONS.block,
  honeypot: ICONS.warning,
  login: ICONS.secret,
  uwuauth: ICONS.securityCheck,
};
const INTROS: Record<ServerSecurityTab, string> = {
  blocks: "logs.blocksIntro",
  honeypot: "logs.honeypotIntro",
  login: "externalLogin.intro",
  uwuauth: "uwuauth.intro",
};

export function ServerSecurityPage({ tab = "blocks" }: { tab?: ServerSecurityTab }) {
  const { t } = useT();
  return (
    <TabbedPage<ServerSecurityTab>
      title={t("serverSecurity.title")}
      intro={t(INTROS[tab])}
      label={t("serverSecurity.tab")}
      value={tab}
      tabs={(Object.keys(SECURITY_PATHS) as ServerSecurityTab[]).map((value) => ({
        value,
        to: SECURITY_PATHS[value],
        icon: KIND_ICONS[value],
        label: t(`serverSecurity.tabs.${value}`),
      }))}
    >
      {tab === "blocks" && <BlocksPage />}
      {tab === "honeypot" && <HoneypotPage />}
      {tab === "login" && <LoginSettingsPage />}
      {tab === "uwuauth" && <UwuauthPage />}
    </TabbedPage>
  );
}
