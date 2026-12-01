import { cx } from "@uwusuite/design";
import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { Link } from "@/lib/router";

export interface Tab<T extends string> {
  value: T;
  label: ReactNode;
  to: string;
  icon?: LucideIcon;
  /** A small number beside the label, e.g. waiting messages. */
  count?: number;
}

/**
 * Tabs that are links, so every tab has its own address. A row too wide for the screen wraps
 * onto more lines, so no tab is ever hidden off the edge.
 */
export function Tabs<T extends string>({ tabs, value, label }: { tabs: Tab<T>[]; value: T; label: string }) {
  return (
    <nav aria-label={label}>
      {/* 20px is half a row: a single row stays a pill, wrapped rows get matching corners. */}
      <ul className="flex w-fit max-w-full flex-wrap gap-1 rounded-[20px] bg-canvas p-1">
        {tabs.map((tab) => {
          const active = tab.value === value;
          const Icon = tab.icon;
          return (
            <li key={tab.value}>
              <Link
                to={tab.to}
                aria-current={active ? "page" : undefined}
                className={cx(
                  "inline-flex h-8 items-center gap-1.5 rounded-full px-3.5 text-[13px] font-semibold whitespace-nowrap transition-colors",
                  active ? "bg-surface text-pink-ink shadow-sm" : "text-muted hover:text-ink",
                )}
              >
                {Icon && <Icon className="size-3.5" aria-hidden />}
                {tab.label}
                {tab.count !== undefined && tab.count > 0 && (
                  <span className="rounded-full bg-pink-solid px-1.5 text-[11px] leading-[18px] font-bold text-on-pink">
                    {tab.count > 999 ? "999+" : tab.count}
                  </span>
                )}
              </Link>
            </li>
          );
        })}
      </ul>
    </nav>
  );
}
