import { NyuScene } from "@/components/nyu/scenes";
import {
  Button,
  LABELS_DE,
  LABELS_EN,
  revealFrom,
  Toaster,
  useAppearance,
  UwuLabels,
  EmptyState,
} from "@uwusuite/design";
import { useEffect, useLayoutEffect, type ReactNode } from "react";
import { LoadError, Loading } from "@/components/StatusViews";
import { AccountHome } from "@/features/account/AccountHome";
import { AiAccessPage } from "@/features/ai/AiAccessPage";
import { ApprovalPage } from "@/features/ai/ApprovalPage";
import { approvalIdOf } from "@/features/ai/model";
import { AccountAssistPage } from "@/features/assist/AccountAssistPage";
import { CalendarsPage } from "@/features/calendars/CalendarsPage";
import { CodesPage } from "@/features/codes/CodesPage";
import { FetchPage } from "@/features/fetch/FetchPage";
import { MovingPage } from "@/features/moving/MovingPage";
import { MovePage } from "@/features/moves/MovePage";
import { NewMovePage } from "@/features/moves/NewMovePage";
import { AddressesPage } from "@/features/addresses/AddressesPage";
import { MaskedPage } from "@/features/masked/MaskedPage";
import { DELIVERY_PATHS, DeliveryPage, type DeliveryTab } from "@/features/admin/DeliveryPage";
import { MAINTENANCE_PATHS, MaintenancePage, type MaintenanceTab } from "@/features/admin/MaintenancePage";
import { ServerPage } from "@/features/admin/ServerPage";
import { SECURITY_PATHS, ServerSecurityPage, type ServerSecurityTab } from "@/features/admin/ServerSecurityPage";
import { DomainPage } from "@/features/domains/DomainPage";
import { ForwardConfirmPage } from "@/features/mailbox/ForwardConfirmPage";
import { MailboxPage } from "@/features/mailbox/MailboxPage";
import { LoginPage } from "@/features/login/LoginPage";
import { OAuthConsentPage } from "@/features/oauth/OAuthConsentPage";
import { PROTOCOLS_PATHS, ProtocolsPage, type ProtocolsTab } from "@/features/logs/ProtocolsPage";
import { PasswordPage } from "@/features/password/PasswordPage";
import { DIRECTORY_PATHS, DirectoryPage, type DirectoryTab } from "@/features/people/DirectoryPage";
import { PersonPage } from "@/features/people/PersonPage";
import { SecurityPage } from "@/features/security/SecurityPage";
import { AdminSettingsPage, SETTINGS_PATHS, type AdminSettingsTab } from "@/features/settings/AdminSettingsPage";
import { SetupWizard } from "@/features/setup/SetupWizard";
import { AccountSpamPage, AdminSpamPage, SPAM_TABS, type SpamTab } from "@/features/spam/SpamPage";
import { useInfo, useSession } from "@/features/session/session";
import { PortalShell } from "@/features/shell/PortalShell";
import { useApplyLanguage, useT } from "@/i18n";
import { MOVED } from "./moved";
import type { Session } from "@/lib/api";
import { matchPath, navigate, usePath } from "@/lib/router";
import { useApplyBrand } from "@/lib/brand";
import { usePrefs } from "@/state/prefs";
import { toasts } from "@/state/toasts";

function NotFound() {
  const { t } = useT();
  return (
    <EmptyState
      art={<NyuScene name="search" />}
      title={t("errors.notFound.title")}
      body={t("errors.notFound.body")}
      action={
        <Button variant="primary" onClick={() => navigate("/account")}>
          {t("errors.notFound.home")}
        </Button>
      }
    />
  );
}

/** An address that moved: replaced in the history, so going back does not land here again. */
function Redirect({ to }: { to: string }) {
  useEffect(() => navigate(to, { replace: true }), [to]);
  return null;
}

/** Which tab of a tabbed page an address opens, if any. */
function tabOf<T extends string>(paths: Record<T, string>, path: string): T | undefined {
  return (Object.keys(paths) as T[]).find((tab) => matchPath(paths[tab], path));
}

/** Pages inside the portal; admin pages only exist for admins. */
function page(path: string, session: Session): ReactNode {
  if (path === "/account") return <AccountHome session={session} />;
  if (path === "/account/security") return <SecurityPage session={session} />;
  if (path === "/account/mail") return <MailboxPage />;
  if (path === "/account/fetch") return <FetchPage />;
  if (path === "/account/moving") return <MovingPage />;
  if (path === "/account/addresses") return <AddressesPage />;
  if (path === "/account/masked") return <MaskedPage />;
  if (path === "/account/codes") return <CodesPage />;
  if (path === "/account/calendars") return <CalendarsPage />;
  if (path === "/account/assist") return <AccountAssistPage webmail={session.webmail} />;
  if (path === "/account/ai") return <AiAccessPage />;
  const approval = matchPath("/account/ai/approvals/:id", path)?.id;
  const approvalId = approval ? approvalIdOf(approval) : null;
  if (approvalId !== null) return <ApprovalPage key={approvalId} id={approvalId} />;
  if (path === "/account/spam") return <AccountSpamPage />;
  if (path === "/account/spam/lists") return <AccountSpamPage tab="lists" />;
  if (path === "/account/spam/learning") return <AccountSpamPage tab="learning" />;
  if (path === "/account/spam/waiting") return <AccountSpamPage tab="waiting" />;
  if (session.account.role !== "admin") return <NotFound />;
  const moved = MOVED[path];
  if (moved) return <Redirect to={moved} />;
  if (matchPath("/admin", path)) return <ServerPage />;
  if (path === "/admin/moves/new") return <NewMovePage />;
  const moveId = matchPath("/admin/moves/:id", path)?.id;
  if (moveId && /^\d+$/.test(moveId)) return <MovePage key={moveId} id={Number(moveId)} />;
  const directoryTab = tabOf<DirectoryTab>(DIRECTORY_PATHS, path);
  if (directoryTab) return <DirectoryPage tab={directoryTab} session={session} />;
  const person = matchPath("/admin/people/:login", path);
  if (person?.login) return <PersonPage key={person.login} login={person.login} session={session} />;
  const domain = matchPath("/admin/domains/:name", path);
  if (domain?.name) return <DomainPage key={domain.name} name={domain.name} />;
  const deliveryTab = tabOf<DeliveryTab>(DELIVERY_PATHS, path);
  if (deliveryTab) return <DeliveryPage tab={deliveryTab} session={session} />;
  const securityTab = tabOf<ServerSecurityTab>(SECURITY_PATHS, path);
  if (securityTab) return <ServerSecurityPage tab={securityTab} />;
  const maintenanceTab = tabOf<MaintenanceTab>(MAINTENANCE_PATHS, path);
  if (maintenanceTab) return <MaintenancePage tab={maintenanceTab} />;
  if (matchPath("/admin/spam", path)) return <AdminSpamPage />;
  const spamTab = matchPath("/admin/spam/:tab", path)?.tab;
  if (spamTab && SPAM_TABS.includes(spamTab as SpamTab)) return <AdminSpamPage tab={spamTab as SpamTab} />;
  const protocolsTab = tabOf<ProtocolsTab>(PROTOCOLS_PATHS, path);
  if (protocolsTab) return <ProtocolsPage tab={protocolsTab} />;
  const settingsTab = tabOf<AdminSettingsTab>(SETTINGS_PATHS, path);
  if (settingsTab) return <AdminSettingsPage tab={settingsTab} session={session} />;
  return <NotFound />;
}

function Portal({ session }: { session: Session }) {
  const path = usePath();
  const entry = path === "/" || path === "/login";

  useEffect(() => {
    if (entry) navigate("/account", { replace: true });
  }, [entry]);

  // Once per start or login: the portal comes out of the logo (hidden on a phone: from the middle).
  useLayoutEffect(() => {
    const root = document.getElementById("root");
    const logo = document.querySelector("[data-uwu-reveal-origin]");
    if (root) revealFrom(root, logo?.getClientRects().length ? logo : root);
  }, []);

  return <PortalShell session={session}>{page(entry ? "/account" : path, session)}</PortalShell>;
}

function Routes() {
  const path = usePath();
  const session = useSession();
  // Also where nobody is logged in: it brings the brand along.
  useInfo();
  const passwordLink = matchPath("/password/:token", path);
  const forwardingLink = matchPath("/forwarding/:token", path);

  // Choosing a password works whether someone is logged in or not.
  if (passwordLink?.token) return <PasswordPage token={passwordLink.token} />;
  // Whoever owns the forwarding address may have no account here at all.
  if (forwardingLink?.token) return <ForwardConfirmPage token={forwardingLink.token} />;
  if (session.isPending) return <Loading fullPage />;
  if (session.isError) {
    return (
      <main className="flex min-h-screen items-center justify-center">
        <LoadError error={session.error} onRetry={() => void session.refetch()} />
      </main>
    );
  }
  // An app asking to sign in with OAuth: after the login (if needed) the question comes up at this
  // same address, its request still in the query.
  if (matchPath("/oauth/authorize", path)) {
    return session.data ? <OAuthConsentPage session={session.data} /> : <LoginPage />;
  }
  // The assistant stays on screen while its second step logs the new admin in.
  if (path === "/setup") return <SetupWizard session={session.data} />;
  if (!session.data) return <LoginPage />;
  return <Portal session={session.data} />;
}

export function App() {
  const theme = usePrefs((s) => s.theme);
  const contrast = usePrefs((s) => s.contrast);
  const motion = usePrefs((s) => s.motion);
  const accent = usePrefs((s) => s.accent);
  useAppearance({ theme, contrast, motion, accent });
  useApplyLanguage();
  useApplyBrand();
  const { t, i18n } = useT();
  // The package's own words (the toast's close button and the like) in the portal's language.
  const labels = {
    ...(i18n.language.startsWith("de") ? LABELS_DE : LABELS_EN),
    close: t("common.close"),
    actions: t("labels.actions"),
    uploadIdle: t("labels.uploadIdle"),
    uploadRelease: t("labels.uploadRelease"),
    uploadStarted: t("labels.uploadStarted"),
    uploadDone: t("labels.uploadDone"),
    uploadFailed: t("labels.uploadFailed"),
  };
  return (
    <UwuLabels labels={labels}>
      <Routes />
      <Toaster store={toasts} />
    </UwuLabels>
  );
}
