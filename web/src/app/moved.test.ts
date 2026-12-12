import { describe, expect, it } from "vitest";
import { DELIVERY_PATHS } from "@/features/admin/DeliveryPage";
import { MAINTENANCE_PATHS } from "@/features/admin/MaintenancePage";
import { SECURITY_PATHS } from "@/features/admin/ServerSecurityPage";
import { PROTOCOLS_PATHS } from "@/features/logs/ProtocolsPage";
import { DIRECTORY_PATHS } from "@/features/people/DirectoryPage";
import { SETTINGS_PATHS } from "@/features/settings/AdminSettingsPage";
import { MOVED } from "./moved";

const CURRENT = new Set(
  [DELIVERY_PATHS, MAINTENANCE_PATHS, SECURITY_PATHS, PROTOCOLS_PATHS, DIRECTORY_PATHS, SETTINGS_PATHS].flatMap(
    (paths) => Object.values(paths),
  ),
);

describe("moved addresses", () => {
  it("lead straight to a page that exists", () => {
    expect(Object.values(MOVED).filter((to) => !CURRENT.has(to))).toEqual([]);
  });

  it("never shadow a page that still lives at that address", () => {
    expect(Object.keys(MOVED).filter((from) => CURRENT.has(from))).toEqual([]);
  });

  it("are not claimed twice by two sections", () => {
    const all = [
      DELIVERY_PATHS,
      MAINTENANCE_PATHS,
      SECURITY_PATHS,
      PROTOCOLS_PATHS,
      DIRECTORY_PATHS,
      SETTINGS_PATHS,
    ].flatMap((paths) => Object.values(paths));
    expect(all.length).toBe(CURRENT.size);
  });
});
