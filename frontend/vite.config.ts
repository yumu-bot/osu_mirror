import tailwindcss from "@tailwindcss/vite";
import adapter from "@sveltejs/adapter-static";
import { sveltekit } from "@sveltejs/kit/vite";
import {
  defineConfig,
  loadEnv,
  searchForWorkspaceRoot,
  type Plugin,
} from "vite";

const PREVIEW_PKG = "@spring/osu-preview";
const PREVIEW_WASM_PREFIX = `${PREVIEW_PKG}/wasm`;

function resolveFromConfig(relativePath: string): string {
  const base = new URL("./", import.meta.url);
  const resolved = new URL(relativePath.replace(/\/+$/, "") + "/", base);
  return decodeURIComponent(resolved.pathname).replace(/\/$/, "");
}

function localOsuPreviewPlugin(localDir: string): Plugin {
  const indexJs = `${localDir}/index.js`;
  const wasmFile = `${localDir}/index_bg.wasm`;

  return {
    name: "local-osu-preview-override",
    enforce: "pre",
    resolveId(source) {
      if (source === PREVIEW_PKG) {
        return indexJs;
      }
      if (
        source === PREVIEW_WASM_PREFIX ||
        source.startsWith(`${PREVIEW_WASM_PREFIX}?`)
      ) {
        const query = source.slice(PREVIEW_WASM_PREFIX.length);
        return `${wasmFile}${query}`;
      }
      return null;
    },
  };
}

export default defineConfig(({ command, mode }) => {
  const env = loadEnv(mode, ".", "");
  // const apiTarget = env.VITE_API_TARGET || "http://192.168.50.202:46487";
  const apiTarget = env.VITE_API_TARGET || "https://mir.365246692.xyz";
  const localPreviewEnv = env.OSU_PREVIEW_LOCAL?.trim();
  const localPreviewDir =
    command === "serve" && localPreviewEnv
      ? resolveFromConfig(localPreviewEnv)
      : null;

  return {
    plugins: [
      ...(localPreviewDir ? [localOsuPreviewPlugin(localPreviewDir)] : []),
      tailwindcss(),
      sveltekit({
        compilerOptions: {
          // Force runes mode for the project, except for libraries. Can be removed in svelte 6.
          runes: ({ filename }) =>
            filename.split(/[/\\]/).includes("node_modules") ? undefined : true,
        },
        adapter: adapter({
          pages: "../dist",
          assets: "../dist",
          fallback: "index.html",
          precompress: false,
          strict: false,
        }),
      }),
    ],
    optimizeDeps: {
      exclude: [PREVIEW_PKG],
    },
    server: {
      fs: {
        allow: [
          searchForWorkspaceRoot(resolveFromConfig(".")),
          ...(localPreviewDir ? [localPreviewDir] : []),
        ],
      },
      proxy: {
        "/api": {
          target: apiTarget,
          changeOrigin: true,
        },
        "/docs": {
          target: apiTarget,
          changeOrigin: true,
        },
      },
    },
  };
});
