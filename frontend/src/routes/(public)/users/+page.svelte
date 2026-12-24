<script lang="ts">
  import { snapshot } from "$app/navigation";
  import { tick } from "svelte";
  import { formatBytes } from "#lib/format";
  import { MODE_LABELS, formatMode } from "#lib/publicBeatmap";
  import {
    BP_LIMIT_OPTIONS,
    parseUserInput,
    type ApiErrorBody,
    type BeatmapsetAvailability,
    type BpLimit,
    type OsuMode,
    type PackDescription,
    type ResolveUserRequest,
    type ResolveUserResponse,
    type UserPackChunk,
    type UserResolveKind,
  } from "#lib/publicUsers";
  import {
    AlertCircle,
    AlertTriangle,
    CheckCircle2,
    ChevronDown,
    ChevronUp,
    Download,
    ExternalLink,
    Loader2,
    Package,
    User,
  } from "@lucide/svelte";

  type PackDownloadState =
    | { status: "idle" }
    | { status: "creating" }
    | { status: "started"; message: string }
    | { status: "error"; message: string };

  let userInput = $state("");
  let inputError = $state("");
  let kind = $state<UserResolveKind>("bp");
  let mode = $state<OsuMode | "default">("default");
  let limit = $state<BpLimit>(100);
  let video = $state(true);

  let resolving = $state(false);
  let resolveError = $state("");
  let resolved = $state<ResolveUserResponse | null>(null);
  let autoDownloadNotice = $state("");
  let detailsOpen = $state(false);
  let packStates = $state<Record<number, PackDownloadState>>({});

  let resolveAbort: AbortController | null = null;
  let queryGeneration = 0;

  snapshot({
    capture: () =>
      $state.snapshot({
        userInput,
        inputError,
        kind,
        mode,
        limit,
        video,
        resolveError,
        resolved,
        autoDownloadNotice,
        detailsOpen,
        packStates,
        y: window.scrollY,
      }),
    restore: (saved) => {
      ({
        userInput,
        inputError,
        kind,
        mode,
        limit,
        video,
        resolveError,
        resolved,
        autoDownloadNotice,
        detailsOpen,
        packStates,
      } = saved);
      for (const [id, state] of Object.entries(packStates)) {
        if (state.status === "creating") delete packStates[Number(id)];
      }
      void tick().then(() => window.scrollTo(0, saved.y));
    },
  });

  $effect(() => {
    return () => {
      resolveAbort?.abort();
    };
  });

  const isNormalAutoDownload = $derived(
    Boolean(
      resolved &&
      resolved.unique_beatmapsets > 0 &&
      resolved.queued_count === 0 &&
      resolved.missing_count === 0 &&
      resolved.disabled_count === 0 &&
      !resolved.incomplete &&
      resolved.packs.length === 1 &&
      resolved.ready_count > 0,
    ),
  );

  const hasNoScoresOrBeatmapsets = $derived(
    Boolean(resolved && resolved.unique_beatmapsets === 0),
  );
  const allUnavailable = $derived(
    Boolean(
      resolved && resolved.unique_beatmapsets > 0 && resolved.ready_count === 0,
    ),
  );

  async function parseErrorResponse(response: Response): Promise<{
    code?: string;
    message?: string;
    retryAfter?: number;
  }> {
    let body: ApiErrorBody | null = null;
    try {
      body = (await response.json()) as ApiErrorBody;
    } catch {
      body = null;
    }
    const headerRetryRaw = response.headers.get("Retry-After");
    const headerRetry =
      headerRetryRaw && /^\d+$/.test(headerRetryRaw.trim())
        ? Number(headerRetryRaw.trim())
        : undefined;
    return {
      code: body?.error,
      message: body?.message,
      retryAfter: body?.retry_after_seconds ?? headerRetry,
    };
  }

  function formatRetrySuffix(seconds?: number): string {
    return seconds && seconds > 0 ? `请在 ${seconds} 秒后重试` : "请稍后重试";
  }

  function triggerBrowserDownload(downloadPath: string) {
    const link = document.createElement("a");
    link.href = downloadPath;
    link.download = "";
    link.rel = "noopener";
    link.className = "hidden";
    document.body.appendChild(link);
    link.click();
    link.remove();
  }

  async function downloadPack(
    pack: UserPackChunk,
    includeVideo: boolean,
    isAuto = false,
  ) {
    const generation = queryGeneration;
    packStates = {
      ...packStates,
      [pack.index]: { status: "creating" },
    };
    try {
      const response = await fetch("/api/packs", {
        method: "POST",
        credentials: "omit",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({
          set_ids: pack.set_ids,
          video: includeVideo,
        }),
      });
      if (generation !== queryGeneration) return;

      if (!response.ok) {
        const err = await parseErrorResponse(response);
        let message = "创建下载包失败，请稍后重试";
        if (response.status === 429) {
          message = `请求过于频繁，${formatRetrySuffix(err.retryAfter)}`;
        } else if (response.status === 404) {
          message = "部分谱面集当前未就绪，请刷新后重试";
        } else if (response.status === 400) {
          message = "打包参数无效或超出单包限制";
        } else if (response.status === 503) {
          message = "打包服务暂不可用，请稍后重试";
        }
        packStates = {
          ...packStates,
          [pack.index]: { status: "error", message },
        };
        if (isAuto) autoDownloadNotice = "";
        return;
      }

      const desc = (await response.json()) as PackDescription;
      if (generation !== queryGeneration) return;

      triggerBrowserDownload(desc.download_path);
      packStates = {
        ...packStates,
        [pack.index]: {
          status: "started",
          message: "已开始下载",
        },
      };
      if (isAuto) {
        autoDownloadNotice = `已开始下载（共 ${pack.count} 个谱面集，预计 ${formatBytes(pack.estimated_bytes)}）`;
      }
    } catch {
      if (generation !== queryGeneration) return;
      packStates = {
        ...packStates,
        [pack.index]: {
          status: "error",
          message: "创建下载包失败，请检查网络后重试",
        },
      };
      if (isAuto) autoDownloadNotice = "";
    }
  }

  async function handleResolve(event: SubmitEvent) {
    event.preventDefault();
    const parsed = parseUserInput(userInput);
    if (!parsed.ok) {
      inputError = parsed.message;
      return;
    }

    inputError = "";
    resolveError = "";
    autoDownloadNotice = "";
    detailsOpen = false;
    packStates = {};
    resolveAbort?.abort();

    const controller = new AbortController();
    resolveAbort = controller;
    const generation = ++queryGeneration;
    resolving = true;

    const payload: ResolveUserRequest =
      kind === "bp"
        ? {
            uid: parsed.uid,
            kind: "bp",
            ...(mode === "default" ? {} : { mode }),
            limit,
            video,
          }
        : { uid: parsed.uid, kind: "beatmapsets", video };

    try {
      const response = await fetch("/api/users/resolve", {
        method: "POST",
        credentials: "omit",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify(payload),
        signal: controller.signal,
      });
      if (controller.signal.aborted || generation !== queryGeneration) return;

      if (!response.ok) {
        const err = await parseErrorResponse(response);
        resolved = null;
        if (response.status === 404 && err.code === "user_not_found") {
          resolveError = `未找到 UID 为 ${parsed.uid} 的 osu! 用户，请确认用户 ID 是否正确`;
        } else if (response.status === 429) {
          resolveError = `请求过于频繁或触发 osu! 官方限流，${formatRetrySuffix(err.retryAfter)}`;
        } else if (response.status === 503) {
          resolveError = `osu! 官方服务暂不可用，${formatRetrySuffix(err.retryAfter)}`;
        } else if (response.status === 400) {
          resolveError = "查询参数无效，请检查用户 ID 或筛选选项";
        } else {
          resolveError = "用户查询失败，请稍后重试";
        }
        return;
      }

      const data = (await response.json()) as ResolveUserResponse;
      if (controller.signal.aborted || generation !== queryGeneration) return;

      resolved = data;

      const canAutoTrigger =
        data.unique_beatmapsets > 0 &&
        data.queued_count === 0 &&
        data.missing_count === 0 &&
        data.disabled_count === 0 &&
        !data.incomplete &&
        data.packs.length === 1 &&
        data.ready_count > 0;

      if (canAutoTrigger) {
        void downloadPack(data.packs[0], data.video, true);
      }
    } catch {
      if (!controller.signal.aborted && generation === queryGeneration) {
        resolved = null;
        resolveError = "查询失败，请检查网络连接后重试";
      }
    } finally {
      if (!controller.signal.aborted && generation === queryGeneration) {
        resolving = false;
      }
    }
  }

  function availabilityBadge(availability: BeatmapsetAvailability): {
    label: string;
    className: string;
  } {
    if (availability === "ready") {
      return {
        label: "已就绪",
        className: "border-emerald-400/30 bg-emerald-500/15 text-emerald-200",
      };
    }
    if (availability === "queued") {
      return {
        label: "队列中",
        className: "border-sky-400/30 bg-sky-500/15 text-sky-200",
      };
    }
    if (availability === "disabled") {
      return {
        label: "已禁用",
        className: "border-rose-400/30 bg-rose-500/15 text-rose-200",
      };
    }
    return {
      label: "未缓存",
      className: "border-amber-400/30 bg-amber-500/15 text-amber-200",
    };
  }

  function unavailableSummaryMessage(res: ResolveUserResponse): string {
    if (
      res.queued_count > 0 &&
      res.missing_count === 0 &&
      res.disabled_count === 0
    ) {
      return "上述谱面集当前均在后台队列中，尚未就绪，暂无法创建下载包。";
    }
    if (res.queued_count > 0 || res.missing_count > 0) {
      return "上述谱面集当前均未就绪（处于队列中或未缓存），暂无法创建下载包。";
    }
    return "上述谱面集当前均不可下载。";
  }

  function incompleteMessage(reason?: string | null): string {
    if (reason === "limit_reached") {
      return "结果不完整：已达到服务端作品分页或数量上限，仅包含部分已获取谱面集。";
    }
    if (reason === "pagination_interrupted") {
      return "结果不完整：获取作品分页过程中触发限流或临时中断，仅包含已获取部分。";
    }
    return "结果不完整：本次仅返回部分谱面集。";
  }

  function emptyResultMessage(res: ResolveUserResponse): string {
    if (res.kind === "bp") {
      const modeLabel =
        res.mode != null
          ? formatMode(res.mode)
          : mode === "default"
            ? "默认"
            : formatMode(mode);
      return `该用户在 ${modeLabel} 模式下暂无公开最佳成绩`;
    }
    return "该用户暂无公开的主创谱面集";
  }

  function packDownloadState(index: number): PackDownloadState {
    return packStates[index] ?? { status: "idle" };
  }
  function beatmapUrl(sid: number, bid: number | null, video: boolean) {
    const params = new URLSearchParams();
    if (bid) params.set("bid", String(bid));
    if (!video) params.set("video", "false");
    return `/beatmapsets/${sid}${params.size ? `?${params}` : ""}`;
  }
</script>

<svelte:head><title>用户一键下载 - osu! 谱面站</title></svelte:head>

<div class="mx-auto max-w-4xl space-y-6">
  <section class="rounded-2xl border border-white/10 bg-[#27262e] p-5 sm:p-6">
    <div class="mb-5 space-y-1">
      <h1 class="text-xl font-semibold text-zinc-100">按 osu! 用户一键下载</h1>
      <p class="text-sm text-zinc-400">
        输入 osu! 用户 ID 或官方个人主页链接，按谱面集去重打包下载本地已缓存的
        BP 或主创作品。
      </p>
    </div>

    <form onsubmit={handleResolve} class="space-y-4">
      <div>
        <input
          aria-label="osu! 用户 ID 或个人主页链接"
          placeholder="输入 osu! 用户 ID 或个人主页链接（如 123456 或 https://osu.ppy.sh/users/123456）"
          bind:value={userInput}
          oninput={() => (inputError = "")}
          class="w-full rounded-xl border border-white/15 bg-[#292830] px-4 py-3 text-sm text-zinc-100 placeholder:text-zinc-500 outline-pink-400"
        />
        {#if inputError}
          <p role="alert" class="mt-2 text-sm text-pink-300">{inputError}</p>
        {/if}
      </div>

      <div class="flex flex-wrap items-center gap-3">
        <div
          class="inline-flex rounded-xl border border-white/10 bg-[#19181d] p-1"
          role="tablist"
        >
          <button
            type="button"
            role="tab"
            aria-selected={kind === "bp"}
            onclick={() => (kind = "bp")}
            class="cursor-pointer rounded-lg px-4 py-1.5 text-sm transition-colors {kind ===
            'bp'
              ? 'bg-pink-500/20 font-medium text-pink-200 ring-1 ring-pink-400/50'
              : 'text-zinc-300 hover:text-zinc-100'}"
          >
            BP
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={kind === "beatmapsets"}
            onclick={() => (kind = "beatmapsets")}
            class="cursor-pointer rounded-lg px-4 py-1.5 text-sm transition-colors {kind ===
            'beatmapsets'
              ? 'bg-pink-500/20 font-medium text-pink-200 ring-1 ring-pink-400/50'
              : 'text-zinc-300 hover:text-zinc-100'}"
          >
            发布的谱面
          </button>
        </div>

        {#if kind === "bp"}
          <label class="flex items-center gap-2 text-sm text-zinc-300">
            <span>模式</span>
            <select
              bind:value={mode}
              class="rounded-xl border border-white/15 bg-[#292830] px-3 py-2 text-sm text-zinc-100 outline-pink-400"
            >
              <option value="default">默认模式</option>
              {#each MODE_LABELS as label, index}
                <option value={index as OsuMode}>{label}</option>
              {/each}
            </select>
          </label>

          <label class="flex items-center gap-2 text-sm text-zinc-300">
            <span>数量</span>
            <select
              bind:value={limit}
              class="rounded-xl border border-white/15 bg-[#292830] px-3 py-2 text-sm text-zinc-100 outline-pink-400"
            >
              {#each BP_LIMIT_OPTIONS as option}
                <option value={option}>前 {option}</option>
              {/each}
            </select>
          </label>
        {/if}

        <label
          class="ml-auto flex cursor-pointer items-center gap-2 text-sm text-zinc-300"
        >
          <input type="checkbox" bind:checked={video} />
          <span>包含视频</span>
        </label>
      </div>

      <div class="flex flex-wrap items-center gap-3 pt-1">
        <button
          type="submit"
          disabled={resolving}
          class="primary disabled:cursor-not-allowed disabled:opacity-60"
        >
          {#if resolving}
            <Loader2 class="size-4 animate-spin" />
            <span>正在查询...</span>
          {:else}
            <Download class="size-4" />
            <span>{kind === "bp" ? "下载 BP 谱面" : "下载发布的谱面"}</span>
          {/if}
        </button>
      </div>
    </form>
  </section>

  {#if resolveError}
    <div
      role="alert"
      class="flex items-start gap-3 rounded-2xl border border-pink-400/30 bg-[#27262e] p-5 text-sm text-zinc-200"
    >
      <AlertCircle class="mt-0.5 size-4 shrink-0 text-pink-300" />
      <span>{resolveError}</span>
    </div>
  {/if}

  {#if resolved}
    {@const includeVideo = resolved.video}
    <section
      class="space-y-5 rounded-2xl border border-white/10 bg-[#27262e] p-5 sm:p-6"
    >
      <div
        class="flex flex-wrap items-center justify-between gap-4 border-b border-white/10 pb-4"
      >
        <div class="flex items-center gap-3.5">
          {#if resolved.user.avatar_url}
            <img
              src={resolved.user.avatar_url}
              alt={resolved.user.username}
              class="size-12 rounded-xl border border-white/10 bg-[#19181d] object-cover"
            />
          {:else}
            <div
              class="grid size-12 place-items-center rounded-xl border border-white/10 bg-[#19181d] text-zinc-400"
            >
              <User class="size-5" />
            </div>
          {/if}
          <div>
            <div class="flex flex-wrap items-center gap-2">
              <h2 class="text-lg font-semibold text-zinc-100">
                {resolved.user.username}
              </h2>
              <span
                class="rounded-lg border border-white/10 bg-[#19181d] px-2 py-0.5 font-mono text-xs text-zinc-400"
              >
                UID {resolved.user.uid}
              </span>
            </div>
            <p class="mt-0.5 text-xs text-zinc-400">
              {#if resolved.kind === "bp"}
                BP · {formatMode(resolved.mode ?? 0)} · 前 {resolved.limit ??
                  100}
              {:else}
                发布的谱面（主创）
              {/if}
              · {resolved.video ? "包含视频" : "不含视频"}
            </p>
          </div>
        </div>

        {#if resolved.unique_beatmapsets > 0}
          <div class="flex flex-wrap gap-2 text-xs">
            {#if resolved.kind === "bp" && resolved.total_scores !== undefined}
              <span
                class="rounded-lg border border-white/10 bg-[#232229] px-2.5 py-1 text-zinc-300"
              >
                成绩 {resolved.total_scores}
              </span>
            {/if}
            <span
              class="rounded-lg border border-white/10 bg-[#232229] px-2.5 py-1 text-zinc-200"
            >
              去重集数 {resolved.unique_beatmapsets}
            </span>
            <span
              class="rounded-lg border border-emerald-400/30 bg-emerald-500/15 px-2.5 py-1 text-emerald-200"
            >
              可下载 {resolved.ready_count}
            </span>
            {#if resolved.queued_count > 0}
              <span
                class="rounded-lg border border-sky-400/30 bg-sky-500/15 px-2.5 py-1 text-sky-200"
              >
                队列中 {resolved.queued_count}
              </span>
            {/if}
            {#if resolved.missing_count > 0}
              <span
                class="rounded-lg border border-amber-400/30 bg-amber-500/15 px-2.5 py-1 text-amber-200"
              >
                未缓存 {resolved.missing_count}
              </span>
            {/if}
            {#if resolved.disabled_count > 0}
              <span
                class="rounded-lg border border-rose-400/30 bg-rose-500/15 px-2.5 py-1 text-rose-200"
              >
                已禁用 {resolved.disabled_count}
              </span>
            {/if}
          </div>
        {/if}
      </div>

      {#if hasNoScoresOrBeatmapsets}
        <div
          role="status"
          class="rounded-xl border border-white/10 bg-[#232229] p-4 text-sm text-zinc-300"
        >
          {emptyResultMessage(resolved)}
        </div>
      {:else}
        {#if resolved.incomplete}
          <div
            role="status"
            class="flex items-start gap-2.5 rounded-xl border border-amber-400/30 bg-amber-500/10 p-3.5 text-sm text-amber-200"
          >
            <AlertTriangle class="mt-0.5 size-4 shrink-0" />
            <span>{incompleteMessage(resolved.incomplete_reason)}</span>
          </div>
        {/if}

        {#if autoDownloadNotice}
          <div
            role="status"
            class="flex items-start gap-2.5 rounded-xl border border-emerald-400/30 bg-emerald-500/10 p-3.5 text-sm text-emerald-200"
          >
            <CheckCircle2 class="mt-0.5 size-4 shrink-0" />
            <span>{autoDownloadNotice}</span>
          </div>
        {/if}

        {#if allUnavailable}
          <div
            role="status"
            class="rounded-xl border border-white/10 bg-[#232229] p-4 text-sm text-zinc-300"
          >
            {unavailableSummaryMessage(resolved)}
          </div>
        {:else if resolved.packs.length === 1}
          {@const pack = resolved.packs[0]}
          {@const state = packDownloadState(pack.index)}
          <div class="flex flex-wrap items-center gap-3">
            <button
              type="button"
              disabled={state.status === "creating"}
              onclick={() => downloadPack(pack, includeVideo)}
              class="primary disabled:cursor-not-allowed disabled:opacity-60"
            >
              {#if state.status === "creating"}
                <Loader2 class="size-4 animate-spin" />
                <span>正在打包...</span>
              {:else}
                <Download class="size-4" />
                <span>
                  {isNormalAutoDownload
                    ? `重新下载（${resolved.ready_count} 个）`
                    : `下载已就绪的 ${resolved.ready_count} 个`}
                  （约 {formatBytes(pack.estimated_bytes)}）
                </span>
              {/if}
            </button>

            {#if state.status === "started" && !autoDownloadNotice}
              <span class="text-sm text-emerald-300">{state.message}</span>
            {:else if state.status === "error"}
              <span role="alert" class="text-sm text-pink-300"
                >{state.message}</span
              >
            {/if}
          </div>
        {:else if resolved.packs.length > 1}
          <div class="space-y-3">
            <p class="text-sm text-zinc-300">
              已按单包数量与体积限制切分为 {resolved.packs.length} 个分卷，请分别点击下载以避免浏览器拦截连续下载：
            </p>
            <div class="grid gap-2.5 sm:grid-cols-2">
              {#each resolved.packs as pack (pack.index)}
                {@const state = packDownloadState(pack.index)}
                <div
                  class="flex items-center justify-between gap-3 rounded-xl border border-white/10 bg-[#232229] p-3.5"
                >
                  <div class="min-w-0">
                    <div
                      class="flex items-center gap-2 text-sm font-medium text-zinc-100"
                    >
                      <Package class="size-4 text-pink-300" />
                      <span>第 {pack.index} 卷</span>
                    </div>
                    <p class="mt-0.5 text-xs text-zinc-400">
                      {pack.count} 个谱面集 · 约 {formatBytes(
                        pack.estimated_bytes,
                      )}
                    </p>
                    {#if state.status === "started"}
                      <p class="mt-1 text-xs text-emerald-300">
                        {state.message}
                      </p>
                    {:else if state.status === "error"}
                      <p role="alert" class="mt-1 text-xs text-pink-300">
                        {state.message}
                      </p>
                    {/if}
                  </div>
                  <button
                    type="button"
                    disabled={state.status === "creating"}
                    onclick={() => downloadPack(pack, includeVideo)}
                    class="primary shrink-0 px-3 py-2 text-xs disabled:cursor-not-allowed disabled:opacity-60"
                  >
                    {#if state.status === "creating"}
                      <Loader2 class="size-3.5 animate-spin" />
                      <span>打包中</span>
                    {:else}
                      <Download class="size-3.5" />
                      <span>下载分卷</span>
                    {/if}
                  </button>
                </div>
              {/each}
            </div>
          </div>
        {/if}

        <div class="border-t border-white/10 pt-3">
          <button
            type="button"
            onclick={() => (detailsOpen = !detailsOpen)}
            class="inline-flex cursor-pointer items-center gap-1.5 text-sm font-medium text-pink-300 transition-colors hover:text-pink-200"
          >
            {#if detailsOpen}
              <ChevronUp class="size-4" />
              <span>收起明细 / 缺失原因</span>
            {:else}
              <ChevronDown class="size-4" />
              <span>查看明细 / 缺失原因（共 {resolved.items.length} 项）</span>
            {/if}
          </button>

          {#if detailsOpen}
            <div
              class="mt-3 divide-y divide-white/10 overflow-hidden rounded-xl border border-white/10 bg-[#232229]"
            >
              {#each resolved.items as item (item.sid)}
                {@const badge = availabilityBadge(item.availability)}
                <div
                  class="flex flex-wrap items-center justify-between gap-3 px-4 py-3 text-sm"
                >
                  <div class="min-w-0 flex-1 space-y-0.5">
                    <div class="flex flex-wrap items-center gap-2">
                      {#if item.availability === "ready"}
                        <a
                          href={beatmapUrl(
                            item.sid,
                            item.representative_bid,
                            resolved.video,
                          )}
                          class="inline-flex items-center gap-1 truncate font-medium text-zinc-100 transition-colors hover:text-pink-300"
                        >
                          <span class="truncate">{item.title}</span>
                          <ExternalLink
                            class="size-3.5 shrink-0 text-zinc-400"
                          />
                        </a>
                      {:else}
                        <span class="truncate font-medium text-zinc-200"
                          >{item.title}</span
                        >
                      {/if}
                      <span class="font-mono text-xs text-zinc-500"
                        >SID {item.sid}</span
                      >
                    </div>
                    <p class="truncate text-xs text-zinc-400">
                      {item.artist} · 谱师 {item.creator} · {item.status}
                      {#if item.top_pp != null}
                        · 最高 {item.top_pp.toFixed(1)} pp
                      {/if}
                      {#if item.score_count && item.score_count > 1}
                        · 命中 {item.score_count} 次
                      {/if}
                      {#if item.availability === "ready" && item.estimated_bytes != null}
                        · 约 {formatBytes(item.estimated_bytes)}
                      {/if}
                    </p>
                    {#if item.availability === "queued"}
                      <p class="text-xs text-sky-200/80">
                        原因：该谱面集当前在后台队列中，尚未就绪
                      </p>
                    {:else if item.availability === "missing"}
                      <p class="text-xs text-amber-200/80">
                        原因：本地尚未缓存该谱面集
                      </p>
                    {:else if item.availability === "disabled"}
                      <p class="text-xs text-rose-200/80">
                        原因：该谱面集已被禁用，不可下载
                      </p>
                    {/if}
                  </div>

                  <span
                    class="shrink-0 rounded-lg border px-2 py-0.5 text-xs {badge.className}"
                  >
                    {badge.label}
                  </span>
                </div>
              {/each}
            </div>
          {/if}
        </div>
      {/if}
    </section>
  {/if}
</div>
