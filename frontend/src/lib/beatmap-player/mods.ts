import type { ModInfo } from "./types";

/**
 * 在预览器中隐藏的 Mod：
 * - DT / HT / NC / DC：倍速类 Mod，前端已有独立倍速滑动条
 * - RX / AP / SO / AL / SG / CL：仅影响游玩判定/操作方式，对自动预览画面无意义
 */
const HIDDEN_PREVIEW_MODS = new Set([
  "DT",
  "HT",
  "NC",
  "DC",
  "RX",
  "AP",
  "SO",
  "AL",
  "SG",
  "CL",
]);

const MANIA_KEY_MODS = [
  "1K",
  "2K",
  "3K",
  "4K",
  "5K",
  "6K",
  "7K",
  "8K",
  "9K",
  "10K",
];

/**
 * 各模式下互斥的 Mod 分组（同一组内最多同时启用一个）。
 */
const MODE_MUTUAL_EXCLUSION_GROUPS: Record<
  string,
  readonly (readonly string[])[]
> = {
  standard: [
    ["EZ", "HR"],
    ["HD", "TC"],
  ],
  taiko: [["EZ", "HR"]],
  catch: [["EZ", "HR"]],
  mania: [MANIA_KEY_MODS, ["HD", "FI", "FL"], ["IN", "HO"]],
};

function normalizeMode(mode: string): string {
  const m = mode.trim().toLowerCase();
  if (m === "osu" || m === "std" || m === "standard") return "standard";
  if (m === "taiko") return "taiko";
  if (m === "catch" || m === "ctb" || m === "fruits") return "catch";
  if (m === "mania") return "mania";
  return m;
}

/**
 * 过滤掉倍速类和对预览无意义的 Mod。
 */
export function filterPreviewMods(mods: ModInfo[]): ModInfo[] {
  return mods.filter(
    (mod) => !HIDDEN_PREVIEW_MODS.has(mod.token.toUpperCase()),
  );
}

/**
 * 获取与指定 Mod 在当前模式下互斥的其他 Mod 列表。
 */
export function getConflictingMods(token: string, mode: string): string[] {
  const upper = token.toUpperCase();
  const groups = MODE_MUTUAL_EXCLUSION_GROUPS[normalizeMode(mode)] ?? [];
  const conflicts = new Set<string>();
  for (const group of groups) {
    if (group.includes(upper)) {
      for (const item of group) {
        if (item !== upper) {
          conflicts.add(item);
        }
      }
    }
  }
  return [...conflicts];
}

/**
 * 切换 Mod 选中状态，并在选中时自动取消同组互斥的 Mod。
 */
export function toggleModWithConflicts(
  currentMods: string[],
  token: string,
  mode: string,
): string[] {
  if (currentMods.includes(token)) {
    return currentMods.filter((m) => m !== token);
  }
  const conflicts = new Set(getConflictingMods(token, mode));
  const next = currentMods.filter((m) => !conflicts.has(m.toUpperCase()));
  next.push(token);
  return next;
}
