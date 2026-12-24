/**
 * osu! 官网现行星级-色彩映射算法 (ppy/osu-web difficultyColourSpectrum)
 * 11 段色阶 + RGB Gamma 2.2 插值（等价于 d3.interpolateRgb.gamma(2.2)）
 */

const SPECTRUM_DOMAIN = [
  0.1, 1.25, 2, 2.5, 3.3, 4.2, 4.9, 5.8, 6.7, 7.7, 9,
] as const;

const SPECTRUM_RANGE: readonly [number, number, number][] = [
  [0x42, 0x90, 0xfb], // #4290FB (0.1*)
  [0x4f, 0xc0, 0xff], // #4FC0FF (1.25*)
  [0x4f, 0xff, 0xd5], // #4FFFD5 (2.0*)
  [0x7c, 0xff, 0x4f], // #7CFF4F (2.5*)
  [0xf6, 0xf0, 0x5c], // #F6F05C (3.3*)
  [0xff, 0x80, 0x68], // #FF8068 (4.2*)
  [0xff, 0x4e, 0x6f], // #FF4E6F (4.9*)
  [0xc6, 0x45, 0xb8], // #C645B8 (5.8*)
  [0x65, 0x63, 0xde], // #6563DE (6.7*)
  [0x18, 0x15, 0x8e], // #18158E (7.7*)
  [0x00, 0x00, 0x00], // #000000 (9.0*+)
];

const GAMMA = 2.2;
const INV_GAMMA = 1 / GAMMA;

export const FALLBACK_DIFFICULTY_COLOR = "#AAAAAA";
export const HIGH_DIFFICULTY_TEXT_COLOR = "#FFD966";
export const LOW_DIFFICULTY_TEXT_COLOR = "#1C1719";

function interpolateGammaChannel(a: number, b: number, t: number): number {
  const ag = Math.pow(a, GAMMA);
  const bg = Math.pow(b, GAMMA);
  const value = Math.pow(ag + t * (bg - ag), INV_GAMMA);
  return Math.max(0, Math.min(255, Math.round(value)));
}

function toHex(r: number, g: number, b: number): string {
  return `#${((1 << 24) | (r << 16) | (g << 8) | b).toString(16).slice(1)}`;
}

/**
 * 按 osu! 官网星级色阶返回对应的 Hex 颜色值。
 * 未知/无效或 < 0.1★ 返回 #AAAAAA，>= 9.0★ 返回 #000000。
 */
export function getDifficultyColor(stars: number | null | undefined): string {
  if (stars == null || !Number.isFinite(stars) || stars < SPECTRUM_DOMAIN[0]) {
    return FALLBACK_DIFFICULTY_COLOR;
  }
  const lastIndex = SPECTRUM_DOMAIN.length - 1;
  if (stars >= SPECTRUM_DOMAIN[lastIndex]) {
    return "#000000";
  }
  for (let i = 0; i < lastIndex; i++) {
    const start = SPECTRUM_DOMAIN[i];
    const end = SPECTRUM_DOMAIN[i + 1];
    if (stars <= end) {
      const t = (stars - start) / (end - start);
      const [r1, g1, b1] = SPECTRUM_RANGE[i];
      const [r2, g2, b2] = SPECTRUM_RANGE[i + 1];
      return toHex(
        interpolateGammaChannel(r1, r2, t),
        interpolateGammaChannel(g1, g2, t),
        interpolateGammaChannel(b1, b2, t),
      );
    }
  }
  return "#000000";
}

/**
 * 官网在 >= 6.5★ 时将星级徽章前景文字/图标切换为金色 (#FFD966)。
 */
export function isHighDifficulty(stars: number | null | undefined): boolean {
  return stars != null && Number.isFinite(stars) && stars >= 6.5;
}

/**
 * >= 8.0★ 时色阶已接近深靛蓝/纯黑，暗色背景下需要金色高亮轮廓保证辨识度。
 */
export function isExtremeDifficulty(stars: number | null | undefined): boolean {
  return stars != null && Number.isFinite(stars) && stars >= 8.0;
}

export function getDifficultyTextColor(
  stars: number | null | undefined,
): string {
  return isHighDifficulty(stars)
    ? HIGH_DIFFICULTY_TEXT_COLOR
    : LOW_DIFFICULTY_TEXT_COLOR;
}

export function formatStars(stars: number | null | undefined): string {
  if (stars == null || !Number.isFinite(stars)) return "--";
  return stars.toFixed(2);
}

export function sortByModeAndStars<
  T extends { mode: number; stars?: number | null },
>(items: readonly T[], getId: (item: T) => number): T[] {
  return [...items].sort((a, b) => {
    if (a.mode !== b.mode) return a.mode - b.mode;
    const sa =
      a.stars != null && Number.isFinite(a.stars)
        ? a.stars
        : Number.POSITIVE_INFINITY;
    const sb =
      b.stars != null && Number.isFinite(b.stars)
        ? b.stars
        : Number.POSITIVE_INFINITY;
    if (sa !== sb) return sa - sb;
    return getId(a) - getId(b);
  });
}
