import { AvatarBlob, Dialog, IconButton, Menu, NavIndicator, Tag, ICONS, Icon, cx } from "@uwusuite/design";
import { useQuery } from "@tanstack/react-query";
import { useEffect, useState, type ReactNode } from "react";
import type { LucideIcon } from "lucide-react";
import { Wordmark } from "@/components/ui/Logo";
import { useT } from "@/i18n";
import { toast } from "@/state/toasts";
import { api, type PictureState, type Session } from "@/lib/api";
import { Link, usePath } from "@/lib/router";
import { adminViewOf, inCalmNav } from "@/features/admin/adminPrefs";
import { useLogout } from "@/features/session/session";
import { AppearanceDialog } from "./AppearanceDialog";
import { seenFeaturesOf, showsNew, useMarkSeen } from "./newBadge";

interface NavItem {
  to: string;
  label: string;
  icon: LucideIcon;
  /** Further addresses this entry stands for, such as the tabs of a page gathered under it. */
  also?: string[];
  /**
   * The version that brought this page. A server updated from an older version shows "New" beside
   * it until the person opens it once (docs/development.md).
   */
  newSince?: string;
  /** A small word beside the label, such as "New"; set from `newSince`. */
  tag?: string;
  /** Runs when the entry is clicked. */
  onOpen?: () => void;
}

interface NavGroup {
  title?: string;
  items: NavItem[];
}

/** Whether a menu entry is the page one is on, or the section it belongs to. */
export function isCurrent(item: Pick<NavItem, "to" | "also">, path: string): boolean {
  // The overviews only light up on their own pages, sections also on their sub-pages.
  const overview = item.to === "/admin" || item.to === "/account";
  return (
    path === item.to ||
    (!overview && path.startsWith(`${item.to}/`)) ||
    (item.also ?? []).some((also) => path === also || path.startsWith(`${also}/`))
  );
}

/** The two halves of the portal: one's own account, and (for admins) the server. */
export type Mode = "account" | "server";

export function modeOf(path: string): Mode {
  return path === "/admin" || path.startsWith("/admin/") ? "server" : "account";
}

function NavRow({ item, path, onNavigate }: { item: NavItem; path: string; onNavigate: () => void }) {
  const active = isCurrent(item, path);
  return (
    <Link
      to={item.to}
      onClick={() => {
        item.onOpen?.();
        onNavigate();
      }}
      aria-current={active ? "page" : undefined}
      className={cx(
        "flex h-9 items-center gap-3 rounded-xl px-3 text-sm font-semibold transition-colors",
        active ? "bg-accent-tint text-accent-ink" : "text-muted hover:bg-accent-tint/50 hover:text-ink",
      )}
    >
      <item.icon className="size-[18px] shrink-0" strokeWidth={2} aria-hidden />
      <span className="truncate">{item.label}</span>
      {item.tag && (
        <Tag tone="pink" className="ml-auto h-[18px] px-1.5 text-[10px]">
          {item.tag}
        </Tag>
      )}
    </Link>
  );
}

function NavGroups({ groups, path, onNavigate }: { groups: NavGroup[]; path: string; onNavigate: () => void }) {
  return (
    <>
      {groups.map((group, index) => (
        <div key={group.title ?? index} className={cx("flex flex-col gap-0.5", index > 0 && !group.title && "pt-4")}>
          {group.title && (
            <p
              className={cx(
                "px-3 pb-1.5 text-[12px] font-bold tracking-wide text-muted uppercase",
                index === 0 ? "pt-1" : "pt-4",
              )}
            >
              {group.title}
            </p>
          )}
          {group.items.map((item) => (
            <NavRow key={item.to} item={item} path={path} onNavigate={onNavigate} />
          ))}
        </div>
      ))}
    </>
  );
}

/** "My account | Server" at the top of the menu; only admins have the second half. */
function ModeSwitch({ mode, onNavigate }: { mode: Mode; onNavigate: () => void }) {
  const { t } = useT();
  const options: { value: Mode; label: string; to: string }[] = [
    { value: "account", label: t("nav.account"), to: "/account" },
    { value: "server", label: t("nav.server"), to: "/admin" },
  ];
  return (
    <nav aria-label={t("nav.mode")} className="flex rounded-full bg-canvas p-1">
      {options.map((option) => (
        <Link
          key={option.value}
          to={option.to}
          onClick={onNavigate}
          aria-current={mode === option.value ? "true" : undefined}
          className={cx(
            "flex h-8 flex-1 items-center justify-center rounded-full px-3 text-[13px] font-semibold whitespace-nowrap transition-colors",
            mode === option.value ? "bg-surface text-accent-ink shadow-sm" : "text-muted hover:text-ink",
          )}
        >
          {option.label}
        </Link>
      ))}
    </nav>
  );
}

function useNavigation(session: Session) {
  const { t } = useT();
  const isAdmin = session.account.role === "admin";
  const calm = isAdmin && adminViewOf(session.preferences) === "simple";
  const seen = seenFeaturesOf(session.preferences);
  const markSeen = useMarkSeen();
  // The id an entry is remembered by once opened, such as "account-codes".
  const withTag = (item: NavItem): NavItem => {
    const id = item.to.slice(1).replaceAll("/", "-");
    if (!item.newSince || !showsNew({ id, since: item.newSince }, session.server.installedVersion, seen)) return item;
    // The server keeps at most 64; the oldest go first.
    return { ...item, tag: t("nav.new"), onOpen: () => markSeen.mutate([...seen, id].slice(-64)) };
  };

  const account: NavGroup[] = [
    {
      title: t("nav.groups.account"),
      items: [
        { to: "/account", label: t("nav.overview"), icon: ICONS.overview },
        { to: "/account/addresses", label: t("nav.addresses"), icon: ICONS.alias },
        { to: "/account/masked", label: t("nav.masked"), icon: ICONS.hide },
        { to: "/account/security", label: t("nav.security"), icon: ICONS.securityCheck },
      ],
    },
    {
      title: t("nav.groups.mail"),
      items: [
        { to: "/account/mail", label: t("nav.mail"), icon: ICONS.forward },
        { to: "/account/spam", label: t("nav.spamFilter"), icon: ICONS.mailProblem },
        { to: "/account/fetch", label: t("nav.fetch"), icon: ICONS.download },
        { to: "/account/moving", label: t("nav.moving"), icon: ICONS.migrate },
        { to: "/account/codes", label: t("nav.codes"), icon: ICONS.secret, newSince: "0.26.0" },
      ],
    },
    {
      title: t("nav.groups.extras"),
      items: [
        { to: "/account/calendars", label: t("nav.calendars"), icon: ICONS.calendar },
        { to: "/account/assist", label: t("nav.assist"), icon: ICONS.ai },
        { to: "/account/ai", label: t("nav.aiAccess"), icon: ICONS.bot, newSince: "0.42.0" },
      ],
    },
  ].map((group) => ({ ...group, items: group.items.map(withTag) }));

  const overview: NavItem = { to: "/admin", label: t("nav.overview"), icon: ICONS.overview };
  const settings: NavItem = { to: "/admin/settings", label: t("nav.settings"), icon: ICONS.settings };
  const sections: NavGroup[] = [
    {
      title: t("nav.groups.manage"),
      items: [
        {
          to: "/admin/people",
          label: t("nav.directory"),
          icon: ICONS.people,
          also: ["/admin/domains", "/admin/moves"],
        },
        { to: "/admin/spam", label: t("nav.spamFilter"), icon: ICONS.spamFilter },
      ],
    },
    {
      title: t("nav.groups.operations"),
      items: [
        { to: "/admin/queue", label: t("nav.delivery"), icon: ICONS.send, also: ["/admin/delivery"] },
        { to: "/admin/stats", label: t("nav.monitoring"), icon: ICONS.summary, also: ["/admin/logs"] },
        { to: "/admin/updates", label: t("nav.maintenance"), icon: ICONS.updates, also: ["/admin/backups"] },
      ],
    },
    {
      title: t("nav.groups.security"),
      items: [{ to: "/admin/security", label: t("nav.security"), icon: ICONS.locked }],
    },
  ];
  const serverItems = [overview, ...sections.flatMap((group) => group.items), settings].map(withTag);
  // The calm view keeps the rest one click away instead of hiding it.
  const server: NavGroup[] = calm
    ? [
        { items: serverItems.filter((item) => inCalmNav(item.to)) },
        { title: t("nav.more"), items: serverItems.filter((item) => !inCalmNav(item.to)) },
      ]
    : [
        { items: [withTag(overview)] },
        ...sections.map((group) => ({ ...group, items: group.items.map(withTag) })),
        { items: [withTag(settings)] },
      ];

  return { isAdmin, account, server, serverItems };
}

function UserMenu({
  session,
  onAppearance,
  onNavigate,
}: {
  session: Session;
  onAppearance: () => void;
  onNavigate: () => void;
}) {
  const { t } = useT();
  const logout = useLogout();
  const name = session.account.name || session.account.login;
  // Same key as the picture card, so a new picture shows here at once.
  const picture = useQuery({
    queryKey: ["picture", "/api/account/picture"],
    queryFn: () => api<PictureState>("/api/account/picture"),
  }).data?.picture;
  return (
    <Menu
      align="start"
      side="above"
      className="w-full"
      items={[
        // A real address, not a route: the webmail is its own app under /mail.
        ...(session.webmail
          ? [{ icon: ICONS.inbox, label: t("nav.openMailbox"), onSelect: () => window.location.assign("/mail") }]
          : []),
        {
          icon: ICONS.appearance,
          label: t("userMenu.appearance"),
          onSelect: () => {
            onNavigate();
            onAppearance();
          },
        },
        {
          icon: ICONS.signOut,
          label: t("userMenu.logout"),
          onSelect: () => logout.mutate(undefined, { onError: () => toast(t("userMenu.logoutFailed"), "error") }),
        },
      ]}
      trigger={(props) => (
        <button
          type="button"
          onClick={props.toggle}
          aria-haspopup={props["aria-haspopup"]}
          aria-expanded={props["aria-expanded"]}
          aria-controls={props["aria-controls"]}
          className="relative flex min-h-[52px] w-full items-center gap-3 rounded-xl border border-hairline p-2 text-left transition-colors hover:bg-accent-tint/50"
        >
          <span aria-hidden className="flex size-8 shrink-0 overflow-hidden rounded-full">
            {picture ? (
              <img src={picture.url} alt="" className="size-full object-cover" />
            ) : (
              <AvatarBlob seed={session.account.login} />
            )}
          </span>
          <span className="min-w-0 flex-1 leading-tight">
            <span className="block truncate text-sm font-semibold">{name}</span>
            <span className="block truncate text-[12px] text-muted">
              {session.account.role === "admin" ? t(`userMenu.role.admin`) : session.account.login}
            </span>
            {/* After the visible name, so what is read out starts with what is seen (WCAG 2.5.3). */}
            <span className="sr-only">{t("userMenu.open")}</span>
          </span>
          <Icon icon={ICONS.switcher} className="size-4 text-faint" aria-hidden />
        </button>
      )}
    />
  );
}

interface TabItem {
  to?: string;
  label: string;
  icon: LucideIcon;
  current: boolean;
}

/** The phone's tab bar: the most used pages of the current half, and "More" for everything. */
function TabBar({ items, onMore, moreOpen }: { items: TabItem[]; onMore: () => void; moreOpen: boolean }) {
  const { t } = useT();
  return (
    <nav
      aria-label={t("nav.label")}
      className="fixed inset-x-0 bottom-0 z-30 border-t border-hairline bg-tabbar pb-[env(safe-area-inset-bottom)] min-[700px]:hidden"
    >
      <ul className="mx-auto flex max-w-[520px] px-[max(8px,env(safe-area-inset-left))]">
        {items.map((item) => {
          const content = (
            <>
              <span
                className={cx(
                  "flex h-7 w-14 items-center justify-center rounded-full transition-colors",
                  item.current && "bg-accent-tint",
                )}
              >
                <item.icon className="size-[22px]" strokeWidth={item.current ? 2.3 : 2} aria-hidden />
              </span>
              <span className="truncate">{item.label}</span>
            </>
          );
          const className = cx(
            "flex min-h-14 w-full flex-col items-center justify-center gap-0.5 pt-1.5 pb-1 text-[11px] font-semibold",
            item.current ? "text-accent-ink" : "text-muted",
          );
          return (
            <li key={item.label} className="flex-1">
              {item.to ? (
                <Link to={item.to} aria-current={item.current ? "page" : undefined} className={className}>
                  {content}
                </Link>
              ) : (
                <button
                  type="button"
                  onClick={onMore}
                  aria-expanded={moreOpen}
                  aria-label={t("nav.more")}
                  className={className}
                >
                  {content}
                </button>
              )}
            </li>
          );
        })}
      </ul>
    </nav>
  );
}

export function PortalShell({ session, children }: { session: Session; children: ReactNode }) {
  const { t } = useT();
  const path = usePath();
  const [more, setMore] = useState(false);
  const [appearance, setAppearance] = useState(false);
  const { isAdmin, account, server, serverItems } = useNavigation(session);
  const mode: Mode = isAdmin ? modeOf(path) : "account";
  const groups = mode === "server" ? server : account;
  const close = () => setMore(false);

  useEffect(() => {
    if (!more) return;
    // The sheet is only for the narrow screen: a wider window shows the sidebar instead.
    const wide = window.matchMedia("(min-width: 700px)");
    const onWide = () => wide.matches && setMore(false);
    wide.addEventListener("change", onWide);
    // Escape closes the person's menu first; its own handler does not keep the sheet from closing too.
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape" && document.querySelector("[role=menu]")) event.preventDefault();
    };
    window.addEventListener("keydown", onKey, true);
    return () => {
      wide.removeEventListener("change", onWide);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [more]);

  const alsoOf = (to: string) => serverItems.find((item) => item.to === to)?.also;
  const tabTargets: { to: string; label: string; icon: LucideIcon; also?: string[] }[] =
    mode === "server"
      ? [
          { to: "/admin", label: t("nav.tabs.server"), icon: ICONS.overview },
          { to: "/admin/people", label: t("nav.tabs.people"), icon: ICONS.people, also: alsoOf("/admin/people") },
          { to: "/admin/queue", label: t("nav.tabs.queue"), icon: ICONS.send, also: alsoOf("/admin/queue") },
        ]
      : [
          { to: "/account", label: t("nav.overview"), icon: ICONS.overview },
          { to: "/account/addresses", label: t("nav.addresses"), icon: ICONS.alias },
          { to: "/account/codes", label: t("nav.tabs.codes"), icon: ICONS.secret },
        ];
  const tabs: TabItem[] = tabTargets.map((target) => ({ ...target, current: !more && isCurrent(target, path) }));
  const inTabs = tabs.some((tab) => tab.current);
  tabs.push({ label: t("nav.more"), icon: ICONS.more, current: more || !inTabs });

  const menu = (inSheet: boolean) => (
    <div className="flex h-full flex-col">
      {isAdmin && (
        <div className="px-0.5 pb-4">
          <ModeSwitch mode={mode} onNavigate={close} />
        </div>
      )}
      <nav aria-label={t("nav.label")} className={cx("flex flex-col", !inSheet && "flex-1 overflow-y-auto")}>
        <NavIndicator />
        <NavGroups groups={groups} path={path} onNavigate={close} />
      </nav>
      <div className="mt-auto pt-3">
        <UserMenu session={session} onAppearance={() => setAppearance(true)} onNavigate={close} />
      </div>
    </div>
  );

  return (
    <div className="min-h-screen min-[700px]:pl-64">
      <aside className="fixed inset-y-0 left-0 hidden w-64 flex-col border-r border-hairline bg-surface px-3 pt-[18px] pb-3 min-[700px]:flex">
        <Link
          to={mode === "server" ? "/admin" : "/account"}
          className="mb-4 self-start rounded-full px-2.5"
          data-uwu-reveal-origin
        >
          <Wordmark className="text-lg" />
          <span className="sr-only"> – {t("nav.home")}</span>
        </Link>
        <div className="min-h-0 flex-1">{menu(false)}</div>
      </aside>

      <main
        key={path}
        className={cx(
          "uwu-page mx-auto w-full max-w-[1080px] px-4 min-[700px]:py-8 sm:px-6 lg:px-10",
          // On the phone: below the status bar and above the tab bar.
          "max-[699px]:pt-[max(16px,env(safe-area-inset-top))] max-[699px]:pb-[calc(88px+env(safe-area-inset-bottom))]",
          "max-[699px]:pr-[max(16px,env(safe-area-inset-right))] max-[699px]:pl-[max(16px,env(safe-area-inset-left))]",
        )}
      >
        {children}
      </main>

      <TabBar items={tabs} moreOpen={more} onMore={() => setMore((open) => !open)} />

      {/* A tap beside the sheet leaves it open; the X, Escape or a choice closes it. */}
      <Dialog
        open={more}
        onClose={close}
        width="sm"
        labelledBy="more-sheet-title"
        padded={false}
        className="mx-0! mt-auto! mb-0! max-h-[85svh]! w-full! max-w-none! rounded-b-none! border-0! motion-safe:open:animate-slide-up!"
      >
        <div className="px-3 pt-2 pb-[calc(12px+env(safe-area-inset-bottom))]">
          <h2 id="more-sheet-title" className="sr-only">
            {t("nav.more")}
          </h2>
          <div className="flex items-center justify-between px-2.5 pb-3">
            <Wordmark className="text-base" />
            <IconButton icon={ICONS.close} label={t("nav.closeMenu")} onClick={close} />
          </div>
          {menu(true)}
        </div>
      </Dialog>
      <AppearanceDialog open={appearance} onClose={() => setAppearance(false)} />
    </div>
  );
}
