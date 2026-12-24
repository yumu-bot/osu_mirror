import createClient, { type Middleware } from "openapi-fetch";
import type { paths } from "./schema.d.ts";
import { auth } from "#lib/stores/auth.svelte";

const authMiddleware: Middleware = {
  async onRequest({ request }) {
    if (auth.token) {
      request.headers.set("Authorization", `Bearer ${auth.token}`);
    }
    return request;
  },
  async onResponse({ response }) {
    if (response.status === 401) {
      auth.logout();
    }
    return response;
  },
};

export const api = createClient<paths>({
  baseUrl: "",
});

api.use(authMiddleware);

export function formatApiError(error: unknown, fallback = "请求失败"): string {
  if (!error) return fallback;
  if (typeof error === "string") return error;
  if (typeof error === "object") {
    const e = error as Record<string, unknown>;
    if (typeof e.error === "string" && typeof e.detail === "string") {
      return `${e.error}: ${e.detail}`;
    }
    if (typeof e.error === "string") return e.error;
    if (typeof e.message === "string") return e.message;
  }
  return fallback;
}

export function beatmapBackgroundUrl(beatmapId: number): string {
  return `/api/beatmaps/${beatmapId}/background`;
}

export function beatmapVideoUrl(beatmapId: number): string {
  return `/api/beatmaps/${beatmapId}/video`;
}

export function beatmapAudioUrl(beatmapId: number): string {
  return `/api/beatmaps/${beatmapId}/audio`;
}

export function beatmapOsuUrl(beatmapId: number): string {
  return `/api/beatmaps/${beatmapId}/osu`;
}

export function beatmapFileUrl(beatmapId: number, filename: string): string {
  const encoded = filename
    .split("/")
    .map((part) => encodeURIComponent(part))
    .join("/");
  return `/api/beatmaps/${beatmapId}/file/${encoded}`;
}
