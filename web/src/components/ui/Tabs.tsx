import { Tabs as SuiteTabs } from "@uwusuite/design";
import type { LucideIcon } from "lucide-react";
import type { ReactNode } from "react";
import { navigate } from "@/lib/router";

export interface Tab<T extends string> {
  value: T;
  label: ReactNode;
  to: string;
  icon?: LucideIcon;
  /** A small number beside the label, e.g. waiting messages. */
  count?: number;
}

/**
 * Tabs that are links, so every tab has its own address. A row too wide for the screen stays one
 * line and scrolls sideways (the design package's `Tabs`), the picked tab in view.
 */
export function Tabs<T extends string>({ tabs, value, label }: { tabs: Tab<T>[]; value: T; label: string }) {
  return (
    <SuiteTabs<T>
      label={label}
      value={value}
      variant="segmented"
      className="w-fit max-w-full"
      onChange={(id) => {
        const tab = tabs.find((candidate) => candidate.value === id);
        if (tab) navigate(tab.to);
      }}
      tabs={tabs.map((tab) => {
        const Icon = tab.icon;
        return {
          id: tab.value,
          href: tab.to,
          label: (
            <>
              {Icon && <Icon className="size-3.5" aria-hidden />}
              {tab.label}
            </>
          ),
          extra: tab.count !== undefined && tab.count > 0 && (
            <span className="rounded-full bg-accent-solid px-1.5 text-[11px] leading-[18px] font-bold text-on-accent">
              {tab.count > 999 ? "999+" : tab.count}
            </span>
          ),
        };
      })}
    />
  );
}
