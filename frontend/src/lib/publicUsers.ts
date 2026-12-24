import { parsePositiveU32 } from "#lib/publicBeatmap";

export type UserResolveKind = "bp" | "beatmapsets";
export type OsuMode = 0 | 1 | 2 | 3;
export type BpLimit = 10 | 50 | 100 | 200;
export type BeatmapsetAvailability =
  "ready" | "queued" | "missing" | "disabled";
export type IncompleteReason = "limit_reached" | "pagination_interrupted";

export interface ResolveUserRequest {
  uid: number;
  kind: UserResolveKind;
  mode?: OsuMode;
  limit?: BpLimit;
  video: boolean;
}

export interface ResolvedUserProfile {
  uid: number;
  username: string;
  avatar_url: string | null;
}

export interface ResolvedUserBeatmapset {
  sid: number;
  title: string;
  artist: string;
  creator: string;
  status: string;
  availability: BeatmapsetAvailability;
  estimated_bytes: number | null;
  representative_bid: number | null;
  top_pp?: number | null;
  score_count?: number;
}

export interface UserPackChunk {
  index: number;
  set_ids: number[];
  count: number;
  estimated_bytes: number;
}

export interface ResolveUserResponse {
  kind: UserResolveKind;
  user: ResolvedUserProfile;
  mode?: number;
  limit?: number;
  video: boolean;
  incomplete: boolean;
  incomplete_reason?: IncompleteReason | null;
  total_scores?: number;
  unique_beatmapsets: number;
  ready_count: number;
  queued_count: number;
  missing_count: number;
  disabled_count: number;
  items: ResolvedUserBeatmapset[];
  packs: UserPackChunk[];
}

export interface PackDescription {
  id: string;
  set_ids: number[];
  video: boolean;
  download_path: string;
}

export interface ApiErrorBody {
  error?: string;
  reason?: string;
  job_id?: number;
  message?: string;
  missing_ids?: number[];
  retry_after_seconds?: number;
}

export type ParseUserResult =
  { ok: true; uid: number } | { ok: false; message: string };

export const BP_LIMIT_OPTIONS: readonly BpLimit[] = [10, 50, 100, 200];

const USER_PROFILE_PATH =
  /^\/(?:users|u)\/([^/]+)(?:\/(?:osu|taiko|fruits|catch|mania))?\/?$/i;

/**
 * 仅解析正整数用户 ID 或 osu.ppy.sh 官方个人主页链接（/users/{uid}、/u/{uid}），
 * 拒绝非官方域名、其他资源路径及用户名形式的路径。
 */
export function parseUserInput(raw: string): ParseUserResult {
  const trimmed = raw.trim();
  if (!trimmed) {
    return { ok: false, message: "请输入 osu! 用户 ID 或官方个人主页链接" };
  }

  if (/^[+-]?\d+(?:\.\d+)?$/.test(trimmed)) {
    const uid = parsePositiveU32(trimmed);
    if (uid !== null) {
      return { ok: true, uid };
    }
    return {
      ok: false,
      message: "请输入有效的正整数 osu! 用户 ID（1 - 4294967295）",
    };
  }

  let parsedUrl: URL | null = null;
  if (trimmed.startsWith("/")) {
    try {
      parsedUrl = new URL(trimmed, "https://osu.ppy.sh");
    } catch {
      return { ok: false, message: "个人主页路径格式无效" };
    }
  } else if (/^osu\.ppy\.sh(?:\/|$)/i.test(trimmed)) {
    try {
      parsedUrl = new URL(`https://${trimmed}`);
    } catch {
      return { ok: false, message: "个人主页链接格式无效" };
    }
  } else if (/^[a-z][a-z\d+.-]*:\/\//i.test(trimmed)) {
    try {
      const candidate = new URL(trimmed);
      const validScheme =
        candidate.protocol === "https:" || candidate.protocol === "http:";
      const validHost =
        candidate.hostname.toLowerCase() === "osu.ppy.sh" &&
        !candidate.username &&
        !candidate.password &&
        !candidate.port;
      if (!validScheme || !validHost) {
        return {
          ok: false,
          message: "仅支持 osu.ppy.sh 官方个人主页链接或正整数用户 ID",
        };
      }
      parsedUrl = candidate;
    } catch {
      return { ok: false, message: "链接格式无效，请检查后重试" };
    }
  } else {
    return {
      ok: false,
      message:
        "请输入正整数用户 ID 或 osu.ppy.sh 官方个人主页链接（暂不支持按用户名查询）",
    };
  }

  const match = USER_PROFILE_PATH.exec(parsedUrl.pathname);
  if (!match) {
    return {
      ok: false,
      message:
        "链接路径无效，请使用如 https://osu.ppy.sh/users/123456 或 /u/123456 的主页链接",
    };
  }

  const rawId = match[1];
  const uid = parsePositiveU32(rawId);
  if (uid === null) {
    return /^\d+$/.test(rawId)
      ? { ok: false, message: "链接中的用户 ID 超出有效正整数范围" }
      : {
          ok: false,
          message: "链接中需包含数字用户 ID，暂不支持用户名形式的主页链接",
        };
  }

  return { ok: true, uid };
}
