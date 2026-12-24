export type OsuPreviewModule = typeof import("@spring/osu-preview");

let initPromise: Promise<OsuPreviewModule> | null = null;

/**
 * 浏览器端动态加载并初始化 osu-beatmap-preview-wasm-lite。
 * 成功后跨实例复用；失败时清除缓存以便重试。
 */
export function loadPreviewWasm(): Promise<OsuPreviewModule> {
  if (typeof window === "undefined") {
    return Promise.reject(new Error("谱面预览仅支持在浏览器环境中运行"));
  }
  if (!initPromise) {
    initPromise = (async () => {
      const [preview, asset] = await Promise.all([
        import("@spring/osu-preview"),
        import("@spring/osu-preview/wasm?url"),
      ]);
      await preview.default({ module_or_path: asset.default });
      return preview;
    })().catch((err) => {
      initPromise = null;
      throw err;
    });
  }
  return initPromise;
}
