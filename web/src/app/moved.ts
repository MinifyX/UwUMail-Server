import { DELIVERY_PATHS } from "@/features/admin/DeliveryPage";
import { SECURITY_PATHS } from "@/features/admin/ServerSecurityPage";
import { PROTOCOLS_PATHS } from "@/features/logs/ProtocolsPage";
import { SETTINGS_PATHS } from "@/features/settings/AdminSettingsPage";

/** Addresses from before pages were gathered into tabs or sorted anew, as bookmarks and old mails still have them. */
export const MOVED: Record<string, string> = {
  "/admin/setup": DELIVERY_PATHS.dns,
  "/admin/mail-flow": DELIVERY_PATHS.dns,
  "/admin/microsoft": DELIVERY_PATHS.microsoft,
  "/admin/reports": DELIVERY_PATHS.reports,
  "/admin/logs/sending": DELIVERY_PATHS.log,
  "/admin/log": PROTOCOLS_PATHS.changes,
  "/admin/logs/shipping": PROTOCOLS_PATHS.export,
  "/admin/logs/blocks": SECURITY_PATHS.blocks,
  // Older alerts and mails link to these.
  "/admin/honeypot": SECURITY_PATHS.honeypot,
  "/admin/logs/honeypot": SECURITY_PATHS.honeypot,
  "/admin/settings/login": SECURITY_PATHS.login,
  "/admin/settings/uwuauth": SECURITY_PATHS.uwuauth,
  "/admin/vpn": SETTINGS_PATHS.vpn,
};
