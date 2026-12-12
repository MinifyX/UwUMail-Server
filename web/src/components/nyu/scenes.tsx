import { NyuScene as PackageScene, type NyuSceneName } from "@uwusuite/design";
import { useBrand } from "@/state/brand";

/** The scenes the portal shows; their poses come from @uwusuite/design (docs/nyu.md there). */
export const SCENE_NAMES = [
  "inbox",
  "search",
  "emptyFolder",
  "pick",
  "noPreview",
  "addons",
  "welcome",
  "done",
  "loadError",
  "offline",
  "noAccount",
] as const satisfies readonly NyuSceneName[];

export type SceneName = (typeof SCENE_NAMES)[number];

/** Nyu for empty states and light errors. Decorative only; nothing when the admin turned the mascot off. */
export function NyuScene({ name, className }: { name: SceneName; className?: string }) {
  const mascot = useBrand((s) => s.mascot);
  if (!mascot) return null;
  return <PackageScene name={name} className={className} />;
}
