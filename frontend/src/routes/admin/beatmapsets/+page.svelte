<script lang="ts">
  import { onMount } from "svelte";
  import { api, formatApiError } from "#lib/api/client";
  import type { components } from "#lib/api/schema.d.ts";
  import {
    formatBytes,
    formatDateTime,
    formatNumber,
    statusVariant,
  } from "#lib/format";
  import { auth } from "#lib/stores/auth.svelte";
  import { loadPageState, savePageState } from "#lib/stores/pageState";
  import PaginationBar from "#lib/components/PaginationBar.svelte";
  import * as Card from "#lib/components/ui/card";
  import * as Table from "#lib/components/ui/table";
  import * as Dialog from "#lib/components/ui/dialog";
  import { Button } from "#lib/components/ui/button";
  import { Input } from "#lib/components/ui/input";
  import { Textarea } from "#lib/components/ui/textarea";
  import { Label } from "#lib/components/ui/label";
  import { Badge } from "#lib/components/ui/badge";
  import { Checkbox } from "#lib/components/ui/checkbox";
  import {
    Search,
    RefreshCw,
    Plus,
    Upload,
    Trash2,
    RotateCcw,
    Ban,
  } from "@lucide/svelte";

  type BeatmapsetSummary = components["schemas"]["BeatmapsetSummary"];
  type CatalogPagination = components["schemas"]["CatalogPagination"];
  type BatchAction = components["schemas"]["BatchAction"];

  let items = $state<BeatmapsetSummary[]>([]);
  let pagination = $state<CatalogPagination | null>(null);
  let loading = $state(true);
  let error = $state("");
  let feedback = $state("");

  const STATE_KEY = "beatmapsets";
  const saved = loadPageState(STATE_KEY, {
    keyword: "",
    source: "",
    readyFilter: "",
    incompleteFilter: "",
    checksumFilter: "",
    disabledFilter: "",
    statusFilter: "",
    pageNum: 1,
    pageSize: 20,
  });

  let keyword = $state(saved.keyword);
  let source = $state(saved.source);
  let readyFilter = $state(saved.readyFilter);
  let incompleteFilter = $state(saved.incompleteFilter);
  let checksumFilter = $state(saved.checksumFilter);
  let disabledFilter = $state(saved.disabledFilter);
  let statusFilter = $state(saved.statusFilter);
  let pageNum = $state(saved.pageNum);
  let pageSize = $state(saved.pageSize);

  function persistState() {
    savePageState(STATE_KEY, {
      keyword,
      source,
      readyFilter,
      incompleteFilter,
      checksumFilter,
      disabledFilter,
      statusFilter,
      pageNum,
      pageSize,
    });
  }

  let selectedIds = $state<number[]>([]);
  let batchLoading = $state(false);

  type ActionItem = components["schemas"]["ActionItem"];

  const MAX_U32 = 4294967295;
  const CACHE_BATCH_CHUNK = 100;

  let cacheDialogOpen = $state(false);
  let cacheSetId = $state("");
  let cacheLoading = $state(false);
  let cacheProgress = $state("");
  let cacheError = $state("");
  let cacheSuccess = $state("");
  let cacheFailures = $state<ActionItem[]>([]);

  function parseCacheSetIds(raw: string): {
    ids: number[];
    duplicates: number;
    invalid: string[];
  } {
    const tokens = raw
      .split(/[,，\r\n]+/)
      .map((s) => s.trim())
      .filter(Boolean);
    const seen = new Set<number>();
    const ids: number[] = [];
    const invalid: string[] = [];
    let duplicates = 0;
    for (const token of tokens) {
      if (!/^\d+$/.test(token)) {
        invalid.push(token);
        continue;
      }
      const num = Number(token);
      if (!Number.isSafeInteger(num) || num <= 0 || num > MAX_U32) {
        invalid.push(token);
        continue;
      }
      if (seen.has(num)) {
        duplicates += 1;
        continue;
      }
      seen.add(num);
      ids.push(num);
    }
    return { ids, duplicates, invalid };
  }

  let cacheParsed = $derived(parseCacheSetIds(cacheSetId));

  let uploadDialogOpen = $state(false);
  let uploadSetId = $state<number>();
  let uploadFiles = $state<FileList | null>(null);
  let uploadLoading = $state(false);
  let uploadProgress = $state(0);

  function handleUploadFileChange(e: Event) {
    const input = e.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    if (!file || uploadSetId != null) return;
    const match = file.name.match(/^(\d+)/);
    if (match) {
      uploadSetId = Number(match[1]);
    }
  }

  function routeSetId(item: BeatmapsetSummary): number {
    return item.official_set_id ?? item.id;
  }

  async function load() {
    persistState();
    loading = true;
    error = "";
    const query: Record<string, unknown> = {
      page: pageNum,
      page_size: pageSize,
    };
    if (keyword.trim()) query.keyword = keyword.trim();
    if (source) query.source = source;
    if (disabledFilter !== "true") {
      if (readyFilter === "true") query.ready = true;
      if (readyFilter === "false") query.ready = false;
      if (incompleteFilter) query.incomplete = incompleteFilter === "true";
      if (checksumFilter) query.checksum_failed = checksumFilter === "true";
    }
    if (disabledFilter === "true") query.disabled = true;
    if (disabledFilter === "false") query.disabled = false;
    if (statusFilter) query.status = statusFilter;

    const { data, error: err } = await api.GET("/api/admin/beatmapsets", {
      params: { query: query as any },
    });
    loading = false;
    if (err || !data) {
      error = formatApiError(err, "加载谱面集列表失败");
      return;
    }
    items = data.items;
    pagination = data.pagination;
    selectedIds = [];
  }

  function switchDisabledView(value: "" | "false" | "true") {
    disabledFilter = value;
    if (value === "true") {
      readyFilter = "";
      incompleteFilter = "";
      checksumFilter = "";
    }
    pageNum = 1;
    load();
  }

  async function deleteAndDisableSet(sid: number) {
    if (
      !confirm(
        `确认删除谱面集 #${sid}？将禁用该谱面集（不再缓存），并立即永久删除其实际文件与索引，保留禁用记录以便在「已禁用」中独立查询。`,
      )
    )
      return;
    batchLoading = true;
    error = "";
    feedback = "";
    const { error: err } = await api.DELETE("/api/admin/beatmapsets/{id}", {
      params: { path: { id: sid }, query: { hard: false } },
    });
    batchLoading = false;
    if (err) {
      error = formatApiError(err, "删除谱面集失败");
      return;
    }
    feedback = `已删除谱面集 #${sid} 的文件与索引并禁用（可在「已禁用」中查询）`;
    await load();
  }

  async function restoreSet(sid: number) {
    batchLoading = true;
    error = "";
    feedback = "";
    const { error: err } = await api.POST(
      "/api/admin/beatmapsets/{id}/restore",
      {
        params: { path: { id: sid } },
      },
    );
    batchLoading = false;
    if (err) {
      error = formatApiError(err, "恢复谱面集失败");
      return;
    }
    feedback = `谱面集 #${sid} 已恢复`;
    await load();
  }

  async function purgeSetRecord(sid: number) {
    if (
      !confirm(
        `确认彻底移除记录 #${sid}？此操作不可逆，移除后不再处于禁用状态（允许后续重新缓存）。`,
      )
    )
      return;
    batchLoading = true;
    error = "";
    feedback = "";
    const { error: err } = await api.DELETE("/api/admin/beatmapsets/{id}", {
      params: { path: { id: sid }, query: { hard: true } },
    });
    batchLoading = false;
    if (err) {
      error = formatApiError(err, "移除记录失败");
      return;
    }
    feedback = `已彻底移除谱面集 #${sid} 记录`;
    await load();
  }

  async function batchDeleteAndDisable() {
    if (selectedIds.length === 0) return;
    if (
      !confirm(
        `确认删除选中的 ${selectedIds.length} 个谱面集？将禁用这些谱面集（不再缓存），并立即永久删除其实际文件与索引，保留禁用记录以便查询。`,
      )
    )
      return;
    await runBatch("disable");
  }

  async function batchHardDelete() {
    if (selectedIds.length === 0) return;
    if (
      !confirm(
        `确认彻底移除选中的 ${selectedIds.length} 个谱面集记录？此操作不可逆，且移除后不再处于禁用状态（允许后续重新缓存）。`,
      )
    )
      return;
    batchLoading = true;
    error = "";
    feedback = "";
    const results = await Promise.allSettled(
      selectedIds.map((id) =>
        api.DELETE("/api/admin/beatmapsets/{id}", {
          params: { path: { id }, query: { hard: true } },
        }),
      ),
    );
    batchLoading = false;
    let succeeded = 0;
    let failed = 0;
    for (const r of results) {
      if (r.status === "fulfilled" && !r.value.error) {
        succeeded += 1;
      } else {
        failed += 1;
      }
    }
    feedback = `批量移除记录完成：成功 ${succeeded}，失败 ${failed}`;
    await load();
  }

  function handleSearch(e: SubmitEvent) {
    e.preventDefault();
    pageNum = 1;
    load();
  }

  function toggleSelect(id: number, checked: boolean) {
    if (checked) {
      if (!selectedIds.includes(id)) selectedIds = [...selectedIds, id];
    } else {
      selectedIds = selectedIds.filter((x) => x !== id);
    }
  }

  function toggleAll(checked: boolean) {
    selectedIds = checked ? items.map((i) => routeSetId(i)) : [];
  }

  async function runBatch(action: BatchAction, updateEnabled?: boolean) {
    if (selectedIds.length === 0) return;
    batchLoading = true;
    feedback = "";
    const { data, error: err } = await api.POST(
      "/api/admin/beatmapsets/batch",
      {
        body: {
          action,
          set_ids: selectedIds,
          ...(updateEnabled !== undefined
            ? { update_enabled: updateEnabled }
            : {}),
        },
      },
    );
    batchLoading = false;
    if (err || !data) {
      error = formatApiError(err, "批量操作失败");
      return;
    }
    feedback = `批量操作完成：成功 ${data.succeeded}，失败 ${data.failed}`;
    await load();
  }

  async function handleCacheSubmit(e: SubmitEvent) {
    e.preventDefault();
    if (cacheLoading || cacheSuccess) return;
    const { ids, invalid } = parseCacheSetIds(cacheSetId);
    if (invalid.length > 0) {
      const preview = invalid.slice(0, 5).join(", ");
      cacheError = `包含无效的 Beatmapset ID: ${preview}${invalid.length > 5 ? ` 等 ${invalid.length} 项` : ""}`;
      return;
    }
    if (ids.length === 0) {
      cacheError = "请输入至少一个有效的官方 Beatmapset ID";
      return;
    }

    cacheLoading = true;
    cacheError = "";
    cacheProgress = "";
    cacheFailures = [];

    try {
      if (ids.length === 1) {
        const id = ids[0];
        const {
          data,
          error: err,
          response,
        } = await api.POST("/api/admin/beatmapsets/{id}/cache", {
          params: { path: { id } },
        });
        if (!response.ok) {
          cacheError = formatApiError(err, "提交缓存任务失败");
          return;
        }
        cacheSuccess =
          data?.status === "ready"
            ? `谱面集 #${id} 已就绪，无需重复缓存`
            : `谱面集 #${id} 的缓存任务已提交${data?.job_id ? `, 任务 #${data.job_id}` : ""}`;
        cacheSetId = "";
      } else {
        let succeeded = 0;
        let failed = 0;
        let ready = 0;
        let queued = 0;
        let processed = 0;
        const failures: ActionItem[] = [];

        for (let i = 0; i < ids.length; i += CACHE_BATCH_CHUNK) {
          const chunk = ids.slice(i, i + CACHE_BATCH_CHUNK);
          cacheProgress = `正在提交 ${processed}/${ids.length}...`;
          const { data, error: err, response } = await api.POST(
            "/api/admin/beatmapsets/batch",
            {
              body: {
                action: "cache",
                set_ids: chunk,
              },
            },
          );
          if (!response.ok || !data) {
            cacheFailures = failures;
            cacheError = `批量提交在第 ${Math.floor(i / CACHE_BATCH_CHUNK) + 1} 批中断（已完成 ${processed}/${ids.length}，成功 ${succeeded}，失败 ${failed}）：${formatApiError(err, "提交缓存任务失败")}`;
            if (processed > 0) await load();
            return;
          }
          processed += chunk.length;
          succeeded += data.succeeded;
          failed += data.failed;
          for (const item of data.results) {
            if (item.ok) {
              if (item.status === "ready") ready += 1;
              else queued += 1;
            } else {
              failures.push(item);
            }
          }
        }

        cacheFailures = failures;
        const details: string[] = [];
        if (queued > 0) details.push(`入队 ${queued}`);
        if (ready > 0) details.push(`已就绪 ${ready}`);
        cacheSuccess = `批量提交完成：共 ${ids.length} 个，成功 ${succeeded}${details.length ? `（${details.join("，")}）` : ""}，失败 ${failed}`;
        cacheSetId = "";
      }
    } catch {
      cacheError = "未能确认提交结果, 请检查网络连接和任务列表";
      return;
    } finally {
      cacheLoading = false;
      cacheProgress = "";
    }
    await load();
  }

  async function handleUploadSubmit(e: SubmitEvent) {
    e.preventDefault();
    if (uploadLoading) return;
    const setId = Number(uploadSetId);
    if (!Number.isInteger(setId) || setId <= 0) {
      error = "请输入有效的 Beatmapset ID";
      return;
    }
    const file = uploadFiles?.[0];
    if (!file) {
      error = "请选择一个 .osz 文件";
      return;
    }
    uploadProgress = 0;
    uploadLoading = true;
    error = "";
    try {
      const res = new XMLHttpRequest();
      res.open(
        "POST",
        `/api/admin/uploads?set_id=${encodeURIComponent(setId)}`,
      );
      res.setRequestHeader("Authorization", `Bearer ${auth.token}`);
      res.setRequestHeader("Content-Type", "application/octet-stream");
      res.responseType = "json";
      res.upload.onprogress = ({ loaded, total }) => {
        uploadProgress = Math.min(
          99,
          Math.floor((loaded / (total || file.size)) * 100),
        );
      };
      res.upload.onload = () => (uploadProgress = 100);
      await new Promise<void>((resolve, reject) => {
        res.onload = () => resolve();
        res.onerror = res.onabort = () => reject(new Error("上传请求失败"));
        res.send(file);
      });
      const body = res.response ?? {};
      if (res.status < 200 || res.status >= 300) {
        error = formatApiError(body, `上传失败 (${res.status})`);
      } else {
        uploadDialogOpen = false;
        uploadSetId = undefined;
        uploadFiles = null;
        feedback = `上传成功，导入任务 #${body.job_id ?? ""}，谱面集 #${body.set_id ?? setId}`;
        await load();
      }
    } catch (e) {
      error = e instanceof Error ? e.message : "上传请求失败";
    } finally {
      uploadLoading = false;
    }
  }

  onMount(load);
</script>

<div class="space-y-4">
  <div class="flex flex-wrap items-center justify-between gap-2">
    <div class="inline-flex items-center gap-1 rounded-md border bg-muted/40 p-1">
      <Button
        size="sm"
        variant={disabledFilter === "" ? "default" : "ghost"}
        class="h-7 px-3 text-xs"
        onclick={() => switchDisabledView("")}
      >
        全部
      </Button>
      <Button
        size="sm"
        variant={disabledFilter === "false" ? "default" : "ghost"}
        class="h-7 px-3 text-xs"
        onclick={() => switchDisabledView("false")}
      >
        正常
      </Button>
      <Button
        size="sm"
        variant={disabledFilter === "true" ? "destructive" : "ghost"}
        class="h-7 gap-1 px-3 text-xs"
        onclick={() => switchDisabledView("true")}
      >
        <Ban class="size-3.5" />
        已禁用
      </Button>
    </div>
    {#if disabledFilter === "true"}
      <span class="text-xs text-muted-foreground">
        已禁用谱面集不再缓存，即使无文件/索引也可在此独立查询与恢复
      </span>
    {/if}
  </div>

  <div
    class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between"
  >
    <form onsubmit={handleSearch} class="flex flex-wrap items-center gap-2">
      <div class="relative w-full sm:w-56">
        <Search
          class="pointer-events-none absolute top-2.5 left-2.5 size-4 text-muted-foreground"
        />
        <Input
          placeholder="搜索标题 / 艺术家 / 作者 / Set ID..."
          class="pl-8"
          bind:value={keyword}
        />
      </div>
      <select
        class="h-9 rounded-md border bg-background px-2.5 text-sm"
        bind:value={source}
        onchange={() => {
          pageNum = 1;
          load();
        }}
      >
        <option value="">全部来源</option>
        <option value="official">官方</option>
        <option value="upload">上传</option>
      </select>
      {#if disabledFilter !== "true"}
        <select
          class="h-9 rounded-md border bg-background px-2.5 text-sm"
          bind:value={readyFilter}
          onchange={() => {
            pageNum = 1;
            load();
          }}
        >
          <option value="">全部就绪状态</option>
          <option value="true">就绪</option>
          <option value="false">未就绪</option>
        </select>
        <select
          class="h-9 rounded-md border bg-background px-2.5 text-sm"
          aria-label="完整性"
          bind:value={incompleteFilter}
          onchange={() => {
            pageNum = 1;
            load();
          }}
        >
          <option value="">全部完整性状态</option>
          <option value="false">完整</option>
          <option value="true">不完整</option>
        </select>
        <select
          class="h-9 rounded-md border bg-background px-2.5 text-sm"
          aria-label="校验状态"
          bind:value={checksumFilter}
          onchange={() => {
            pageNum = 1;
            load();
          }}
        >
          <option value="">全部校验状态</option>
          <option value="false">校验通过</option>
          <option value="true">校验不通过</option>
        </select>
      {/if}
      <select
        class="h-9 rounded-md border bg-background px-2.5 text-sm"
        bind:value={statusFilter}
        onchange={() => {
          pageNum = 1;
          load();
        }}
      >
        <option value="">全部谱面状态</option>
        <option value="ranked">Ranked</option>
        <option value="approved">Approved</option>
        <option value="qualified">Qualified</option>
        <option value="loved">Loved</option>
        <option value="pending">Pending</option>
        <option value="wip">WIP</option>
        <option value="graveyard">Graveyard</option>
      </select>
      <Button type="submit" size="sm" variant="secondary">查询</Button>
    </form>

    <div class="flex flex-wrap items-center gap-2">
      <Button
        size="sm"
        variant="outline"
        onclick={() => {
          if (!cacheLoading) {
            cacheError = "";
            cacheSuccess = "";
            cacheProgress = "";
            cacheFailures = [];
          }
          cacheDialogOpen = true;
        }}
        class="gap-1.5"
      >
        <Plus class="size-3.5" />
        主动缓存
      </Button>
      <Button
        size="sm"
        variant="outline"
        onclick={() => (uploadDialogOpen = true)}
        class="gap-1.5"
      >
        <Upload class="size-3.5" />
        上传 .osz
      </Button>
      <Button size="sm" variant="ghost" onclick={load} disabled={loading}>
        <RefreshCw class="size-4 {loading ? 'animate-spin' : ''}" />
      </Button>
    </div>
  </div>

  {#if feedback}
    <div class="rounded-md border bg-muted/50 px-3 py-2 text-sm">
      {feedback}
    </div>
  {/if}
  {#if error}
    <div
      class="rounded-md border border-destructive px-3 py-2 text-sm text-destructive"
    >
      {error}
    </div>
  {/if}

  {#if selectedIds.length > 0}
    <div
      class="flex flex-wrap items-center gap-2 rounded-md border bg-muted/40 px-3 py-2 text-sm"
    >
      <span class="font-medium">已选 {selectedIds.length} 项</span>
      <Button
        size="sm"
        variant="outline"
        disabled={batchLoading}
        onclick={() => runBatch("cache")}
      >
        批量缓存
      </Button>
      <Button
        size="sm"
        variant="outline"
        disabled={batchLoading}
        onclick={() => runBatch("restore")}
      >
        批量恢复
      </Button>
      <Button
        size="sm"
        variant="destructive"
        disabled={batchLoading}
        onclick={batchDeleteAndDisable}
      >
        批量删除 (禁用并清文件)
      </Button>
      <Button
        size="sm"
        variant="outline"
        disabled={batchLoading}
        onclick={batchHardDelete}
      >
        批量移除记录
      </Button>
    </div>
  {/if}

  <!-- 移动端卡片列表 -->
  <div class="space-y-2.5 md:hidden">
    {#if loading && items.length === 0}
      <Card.Root
        ><Card.Content class="py-8 text-center text-sm text-muted-foreground"
          >加载中...</Card.Content
        ></Card.Root
      >
    {:else if items.length === 0}
      <Card.Root
        ><Card.Content class="py-8 text-center text-sm text-muted-foreground"
          >暂无谱面集数据</Card.Content
        ></Card.Root
      >
    {:else}
      {#each items as item (item.id)}
        {@const sid = routeSetId(item)}
        <Card.Root>
          <Card.Content class="space-y-2.5 p-3.5">
            <div class="flex items-start justify-between gap-2">
              <div class="flex min-w-0 items-start gap-2.5">
                <Checkbox
                  class="mt-0.5"
                  checked={selectedIds.includes(sid)}
                  onCheckedChange={(v) => toggleSelect(sid, Boolean(v))}
                />
                <div class="min-w-0">
                  <a
                    href="/admin/beatmapsets/{sid}"
                    class="block truncate text-sm font-medium hover:underline"
                  >
                    {item.title || "(无标题)"}
                  </a>
                  <div class="truncate text-xs text-muted-foreground">
                    {item.artist || "-"} · {item.creator || "-"}
                  </div>
                </div>
              </div>
              <a
                href="/admin/beatmapsets/{sid}"
                class="shrink-0 font-mono text-xs text-muted-foreground hover:underline"
              >
                #{sid}
              </a>
            </div>
            <div class="flex flex-wrap items-center gap-1">
              <Badge variant="outline" class="text-[10px]">{item.source}</Badge>
              {#if item.disabled}
                <Badge variant="destructive" class="text-[10px]">已禁用</Badge>
              {:else if item.ready}
                <Badge variant="default" class="text-[10px]">就绪</Badge>
                {#if item.incomplete}<Badge
                    variant="outline"
                    class="text-[10px]">不完整</Badge
                  >{/if}
                {#if item.checksum_failed}<Badge
                    variant="outline"
                    class="text-[10px]">校验未通过</Badge
                  >{/if}
              {:else}
                <Badge variant="secondary" class="text-[10px]">未就绪</Badge>
              {/if}
              {#if item.status}
                <Badge variant={statusVariant(item.status)} class="text-[10px]"
                  >{item.status}</Badge
                >
              {/if}
            </div>
            <div
              class="flex items-center justify-between text-xs text-muted-foreground"
            >
              <span
                >{item.stats.beatmap_count} 谱面 · {item.stats.file_count} 文件</span
              >
              <span class="font-mono">{formatBytes(item.stats.total_size)}</span
              >
            </div>
            {#if item.disabled && item.disabled_at}
              <div class="text-xs text-muted-foreground">
                禁用时间: {formatDateTime(item.disabled_at)}{item.disable_reason
                  ? ` · ${item.disable_reason}`
                  : ""}
              </div>
            {/if}
            <div class="flex justify-end gap-1.5 pt-1">
              {#if item.disabled}
                <Button
                  size="sm"
                  variant="outline"
                  disabled={batchLoading}
                  onclick={() => restoreSet(sid)}
                  class="h-7 gap-1 px-2 text-xs"
                >
                  <RotateCcw class="size-3.5" />
                  恢复
                </Button>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={batchLoading}
                  onclick={() => purgeSetRecord(sid)}
                  class="h-7 gap-1 px-2 text-xs text-destructive"
                >
                  <Trash2 class="size-3.5" />
                  移除记录
                </Button>
              {:else}
                <Button
                  size="sm"
                  variant="destructive"
                  disabled={batchLoading}
                  onclick={() => deleteAndDisableSet(sid)}
                  class="h-7 gap-1 px-2 text-xs"
                >
                  <Trash2 class="size-3.5" />
                  删除
                </Button>
              {/if}
            </div>
          </Card.Content>
        </Card.Root>
      {/each}
    {/if}
  </div>

  <!-- PC 端表格 -->
  <Card.Root class="hidden md:block">
    <div class="overflow-x-auto">
      <Table.Root>
        <Table.Header>
          <Table.Row>
            <Table.Head class="w-10">
              <Checkbox
                checked={items.length > 0 &&
                  selectedIds.length === items.length}
                onCheckedChange={(v) => toggleAll(Boolean(v))}
              />
            </Table.Head>
            <Table.Head>Set ID</Table.Head>
            <Table.Head>谱面集</Table.Head>
            <Table.Head>来源 / 状态</Table.Head>
            <Table.Head class="text-right">谱面 / 文件</Table.Head>
            <Table.Head class="text-right">占用空间</Table.Head>
            <Table.Head>{disabledFilter === "true" ? "禁用时间" : "更新时间"}</Table.Head>
            <Table.Head class="text-right">操作</Table.Head>
          </Table.Row>
        </Table.Header>
        <Table.Body>
          {#if loading && items.length === 0}
            <Table.Row>
              <Table.Cell
                colspan={8}
                class="py-8 text-center text-sm text-muted-foreground"
              >
                加载中...
              </Table.Cell>
            </Table.Row>
          {:else if items.length === 0}
            <Table.Row>
              <Table.Cell
                colspan={8}
                class="py-8 text-center text-sm text-muted-foreground"
              >
                暂无谱面集数据
              </Table.Cell>
            </Table.Row>
          {:else}
            {#each items as item (item.id)}
              {@const sid = routeSetId(item)}
              <Table.Row>
                <Table.Cell>
                  <Checkbox
                    checked={selectedIds.includes(sid)}
                    onCheckedChange={(v) => toggleSelect(sid, Boolean(v))}
                  />
                </Table.Cell>
                <Table.Cell class="font-mono text-xs">
                  <a
                    href="/admin/beatmapsets/{sid}"
                    class="underline-offset-4 hover:underline"
                  >
                    #{sid}
                  </a>
                </Table.Cell>
                <Table.Cell class="max-w-xs">
                  <a
                    href="/admin/beatmapsets/{sid}"
                    class="block font-medium hover:underline"
                  >
                    <div class="truncate">{item.title || "(无标题)"}</div>
                  </a>
                  <div class="truncate text-xs text-muted-foreground">
                    {item.artist || "-"} · {item.creator || "-"}
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <div class="flex flex-wrap gap-1">
                    <Badge variant="outline">{item.source}</Badge>
                    {#if item.disabled}
                      <Badge variant="destructive">已禁用</Badge>
                    {:else if item.ready}
                      <Badge variant="default">就绪</Badge>
                      {#if item.incomplete}<Badge variant="outline"
                          >不完整</Badge
                        >{/if}
                      {#if item.checksum_failed}<Badge variant="outline"
                          >校验未通过</Badge
                        >{/if}
                    {:else}
                      <Badge variant="secondary">未就绪</Badge>
                    {/if}
                    {#if item.status}
                      <Badge variant={statusVariant(item.status)}
                        >{item.status}</Badge
                      >
                    {/if}
                  </div>
                </Table.Cell>
                <Table.Cell class="text-right text-xs">
                  {item.stats.beatmap_count} 谱面 / {item.stats.file_count} 文件
                </Table.Cell>
                <Table.Cell class="text-right font-mono text-xs">
                  {formatBytes(item.stats.total_size)}
                </Table.Cell>
                <Table.Cell class="text-xs text-muted-foreground">
                  {#if disabledFilter === "true" && item.disabled_at}
                    <div>{formatDateTime(item.disabled_at)}</div>
                    {#if item.disable_reason}
                      <div class="truncate max-w-40 text-[11px]" title={item.disable_reason}>
                        {item.disable_reason}
                      </div>
                    {/if}
                  {:else}
                    {formatDateTime(item.updated_at)}
                  {/if}
                </Table.Cell>
                <Table.Cell class="text-right">
                  <div class="flex justify-end gap-1">
                    {#if item.disabled}
                      <Button
                        size="sm"
                        variant="ghost"
                        disabled={batchLoading}
                        onclick={() => restoreSet(sid)}
                        title="恢复"
                      >
                        <RotateCcw class="size-3.5" />
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        disabled={batchLoading}
                        onclick={() => purgeSetRecord(sid)}
                        title="彻底移除记录（允许重新缓存）"
                      >
                        <Trash2 class="size-3.5 text-destructive" />
                      </Button>
                    {:else}
                      <Button
                        size="sm"
                        variant="ghost"
                        disabled={batchLoading}
                        onclick={() => deleteAndDisableSet(sid)}
                        title="删除（禁用不再缓存并永久删除文件与索引）"
                      >
                        <Trash2 class="size-3.5 text-destructive" />
                      </Button>
                    {/if}
                  </div>
                </Table.Cell>
              </Table.Row>
            {/each}
          {/if}
        </Table.Body>
      </Table.Root>
    </div>
  </Card.Root>

  {#if pagination}
    <PaginationBar
      {pagination}
      {pageNum}
      {pageSize}
      {loading}
      onPageChange={(p) => {
        pageNum = p;
        load();
      }}
      onPageSizeChange={(s) => {
        pageSize = s;
        pageNum = 1;
        load();
      }}
      onError={(msg) => (error = msg)}
    />
  {/if}
</div>

<Dialog.Root bind:open={cacheDialogOpen}>
  <Dialog.Content class="sm:max-w-md">
    <Dialog.Header>
      <Dialog.Title>主动缓存谱面集</Dialog.Title>
      <Dialog.Description
        >{cacheSuccess ||
          "输入单个或多个官方 osu! Beatmapset ID（使用 ',' 分隔）以提交下载缓存任务"}</Dialog.Description
      >
    </Dialog.Header>
    {#if cacheSuccess}
      {#if cacheFailures.length > 0}
        <div
          class="max-h-48 space-y-1 overflow-y-auto rounded-md border border-destructive/40 bg-destructive/5 p-2.5 text-xs"
        >
          <div class="font-medium text-destructive">
            失败明细 ({cacheFailures.length})
          </div>
          {#each cacheFailures as item (item.set_id)}
            <div class="flex items-center justify-between gap-2">
              <span class="font-mono">#{item.set_id}</span>
              <span class="truncate text-destructive"
                >{item.error || item.status}</span
              >
            </div>
          {/each}
        </div>
      {/if}
      <Dialog.Footer>
        <Button onclick={() => (cacheDialogOpen = false)}>完成</Button>
      </Dialog.Footer>
    {:else}
      <form onsubmit={handleCacheSubmit} class="min-w-0 space-y-4">
        <div class="min-w-0 space-y-2">
          <Label for="cache-set-id">Beatmapset ID（多个用 , 分隔）</Label>
          <Textarea
            id="cache-set-id"
            rows={4}
            class="max-h-48 resize-y overflow-y-auto break-all font-mono text-xs"
            placeholder="例如 123456, 234567, 345678"
            bind:value={cacheSetId}
            disabled={cacheLoading}
          />
          {#if cacheSetId.trim()}
            <p class="text-xs text-muted-foreground">
              已识别 {cacheParsed.ids.length} 个有效 ID{#if cacheParsed.duplicates > 0}（自动去重 {cacheParsed.duplicates} 个）{/if}{#if cacheParsed.invalid.length > 0}
                · <span class="text-destructive"
                  >{cacheParsed.invalid.length} 项格式无效</span
                >{/if}
            </p>
          {/if}
          {#if cacheProgress}
            <p class="text-xs text-muted-foreground">{cacheProgress}</p>
          {/if}
          {#if cacheError}
            <p role="alert" class="text-sm text-destructive">{cacheError}</p>
          {/if}
        </div>
        <Dialog.Footer>
          <Button
            type="button"
            variant="outline"
            onclick={() => (cacheDialogOpen = false)}>取消</Button
          >
          <Button type="submit" disabled={cacheLoading}
            >{cacheLoading
              ? cacheProgress || "提交中..."
              : cacheParsed.ids.length > 1
                ? `批量提交 (${cacheParsed.ids.length})`
                : "提交"}</Button
          >
        </Dialog.Footer>
      </form>
    {/if}
  </Dialog.Content>
</Dialog.Root>

<Dialog.Root bind:open={uploadDialogOpen}>
  <Dialog.Content class="sm:max-w-md">
    <Dialog.Header>
      <Dialog.Title>上传 .osz 谱面集</Dialog.Title>
      <Dialog.Description
        >选择本地 .osz 压缩包并提交后台导入任务</Dialog.Description
      >
    </Dialog.Header>
    <form onsubmit={handleUploadSubmit} class="space-y-4">
      <div class="space-y-2">
        <Label for="osz-file">.osz 文件</Label>
        <Input
          id="osz-file"
          type="file"
          accept=".osz"
          disabled={uploadLoading}
          bind:files={uploadFiles}
          onchange={handleUploadFileChange}
        />
      </div>
      <div class="space-y-2">
        <Label for="upload-set-id">Beatmapset ID</Label>
        <Input
          id="upload-set-id"
          disabled={uploadLoading}
          type="number"
          placeholder="选择文件后自动提取，也可手动填写"
          bind:value={uploadSetId}
        />
      </div>
      {#if uploadLoading}
        <div class="space-y-2">
          <div class="flex justify-between text-sm text-muted-foreground">
            <span>{uploadProgress === 100 ? "等待服务器响应" : "正在上传"}</span
            >
            <span class="tabular-nums">{uploadProgress}%</span>
          </div>
          <div
            role="progressbar"
            aria-label="文件上传进度"
            aria-valuenow={uploadProgress}
            class="h-2 overflow-hidden rounded-full bg-muted"
          >
            <div
              class="h-full rounded-full bg-primary transition-[width]"
              style:width="{uploadProgress}%"
            ></div>
          </div>
        </div>
      {/if}
      <Dialog.Footer>
        <Button
          type="button"
          variant="outline"
          onclick={() => (uploadDialogOpen = false)}
          >{uploadLoading ? "隐藏" : "取消"}</Button
        >
        <Button type="submit" disabled={uploadLoading}
          >{uploadLoading ? "上传中..." : "开始上传"}</Button
        >
      </Dialog.Footer>
    </form>
  </Dialog.Content>
</Dialog.Root>
