<script lang="ts">
  import { onMount } from "svelte";
  import { api, formatApiError } from "#lib/api/client";
  import type { components } from "#lib/api/schema.d.ts";
  import { formatBytes, formatDateTime, statusVariant } from "#lib/format";
  import { loadPageState, savePageState } from "#lib/stores/pageState";
  import * as Card from "#lib/components/ui/card";
  import * as Table from "#lib/components/ui/table";
  import * as Dialog from "#lib/components/ui/dialog";
  import { Button } from "#lib/components/ui/button";
  import { Input } from "#lib/components/ui/input";
  import { Badge } from "#lib/components/ui/badge";
  import {
    RefreshCw,
    RotateCcw,
    XCircle,
    Eye,
    Trash2,
    Eraser,
  } from "@lucide/svelte";

  type JobHistoryItem = components["schemas"]["JobHistoryItem"];
  type JobHistoryDetail = components["schemas"]["JobHistoryDetail"];
  type JobBatchRequest = components["schemas"]["JobBatchRequest"];

  let items = $state<JobHistoryItem[]>([]);
  let nextCursor = $state<number | null>(null);
  let hasMore = $state(false);
  let loading = $state(true);
  let error = $state("");
  let feedback = $state("");

  const STATE_KEY = "jobs";
  const saved = loadPageState(STATE_KEY, {
    kindFilter: "",
    stateFilter: "",
    setIdFilter: "",
    fromFilter: "",
    toFilter: "",
  });

  let kindFilter = $state(saved.kindFilter);
  let stateFilter = $state(saved.stateFilter);
  let setIdFilter = $state(saved.setIdFilter);
  let fromFilter = $state(saved.fromFilter);
  let toFilter = $state(saved.toFilter);

  function persistState() {
    savePageState(STATE_KEY, {
      kindFilter,
      stateFilter,
      setIdFilter,
      fromFilter,
      toFilter,
    });
  }
  let filters = $derived({
    kind: kindFilter.trim() || undefined,
    state: stateFilter || undefined,
    set_id: setIdFilter.trim() ? Number(setIdFilter.trim()) : undefined,
    from: fromFilter ? new Date(fromFilter).toISOString() : undefined,
    to: toFilter ? new Date(toFilter).toISOString() : undefined,
  });
  let applied = $state<typeof filters>();
  let dirty = $derived(
    !applied ||
      applied.kind !== filters.kind ||
      applied.state !== filters.state ||
      applied.set_id !== filters.set_id ||
      applied.from !== filters.from ||
      applied.to !== filters.to,
  );
  let batchBusy = $state(false);
  let confirmOpen = $state(false);
  let batch = $state<JobBatchRequest>();
  let matched = $state(0);

  let detailOpen = $state(false);
  let detail = $state<JobHistoryDetail | null>(null);
  let detailLoading = $state(false);

  async function load(cursor?: number) {
    if (filters.from && filters.to && filters.from >= filters.to) {
      error = "开始时间必须早于结束时间";
      return;
    }
    if (
      filters.set_id !== undefined &&
      (!Number.isSafeInteger(filters.set_id) || filters.set_id <= 0)
    ) {
      error = "Set ID 必须是正整数";
      return;
    }
    persistState();
    loading = true;
    error = "";
    const query = { ...filters, limit: 30, cursor };
    try {
      const { data, error: err } = await api.GET("/api/admin/jobs", {
        params: { query },
      });
      if (!data) throw err;
      applied = query;
      items = cursor ? [...items, ...data.items] : data.items;
      nextCursor = data.pagination.next_cursor ?? null;
      hasMore = data.pagination.has_more;
    } catch (err) {
      error = formatApiError(err, "加载任务列表失败");
    } finally {
      loading = false;
    }
  }

  const STATE_LABELS: Record<string, string> = {
    queued: "排队中",
    running: "运行中",
    succeeded: "成功",
    failed: "失败",
    cancelled: "已取消",
  };

  async function previewBatch(action: JobBatchRequest["action"]) {
    if (dirty || batchBusy) return;
    if (action !== "delete" && filters.state !== "failed") return;
    if (action === "delete" && filters.state === "running") return;
    batchBusy = true;
    feedback = error = "";
    const body: JobBatchRequest = {
      ...filters,
      state: action === "delete" ? (filters.state ?? null) : "failed",
      action,
      preview: true,
      as_of: new Date().toISOString(),
    };
    try {
      const { data, error: err } = await api.POST("/api/admin/jobs/batch", {
        body,
      });
      if (!data) throw err;
      matched = data.matched;
      if (!matched) {
        feedback =
          action === "delete" ? "没有匹配的可删除任务" : "没有匹配的失败任务";
        return;
      }
      batch = body;
      confirmOpen = true;
    } catch (err) {
      error = formatApiError(err, "预览失败");
    } finally {
      batchBusy = false;
    }
  }

  async function runBatch() {
    if (!batch || batchBusy) return;
    const body = { ...batch, preview: false };
    confirmOpen = false;
    batchBusy = true;
    let processed = 0,
      relatedJobs = 0,
      sets = 0,
      skipped = 0,
      failed = 0,
      files = 0;
    feedback = `正在处理 0/${matched}`;
    try {
      do {
        const { data, error: err } = await api.POST("/api/admin/jobs/batch", {
          body,
        });
        if (!data) throw err;
        processed += data.processed;
        relatedJobs += data.related_jobs ?? 0;
        sets += data.sets ?? 0;
        skipped += data.skipped;
        failed += data.failed;
        files += data.files;
        body.cursor = data.next_cursor;
        let result: string;
        if (body.action === "retry") {
          result = `已提交重试 ${processed}`;
        } else if (body.action === "cleanup") {
          result = `已清理 ${processed} 个任务, 删除 ${files} 个文件`;
        } else {
          const extras: string[] = [];
          if (relatedJobs > 0) extras.push(`连带相关任务 ${relatedJobs}`);
          if (sets > 0) extras.push(`删除索引 ${sets}`);
          if (files > 0) extras.push(`删除文件 ${files}`);
          result = `已删除 ${processed} 个任务${extras.length ? ` (${extras.join(", ")})` : ""}`;
        }
        feedback = `${result}, 跳过 ${skipped}, 失败 ${failed}`;
        if (body.cursor)
          feedback += ` (处理中 ${processed + skipped + failed}/${matched})`;
      } while (body.cursor);
      await load();
    } catch (err) {
      feedback = `已确认处理 ${processed}, 连带相关任务 ${relatedJobs}, 删除索引 ${sets}, 删除文件 ${files}, 跳过 ${skipped}, 失败 ${failed}`;
      error = `批量操作中断, 请核对最后一批结果. ${formatApiError(err)}`;
    } finally {
      batchBusy = false;
    }
  }

  async function openDetail(id: number) {
    detailOpen = true;
    detail = null;
    detailLoading = true;
    const { data, error: err } = await api.GET("/api/admin/jobs/{id}", {
      params: { path: { id } },
    });
    detailLoading = false;
    if (err || !data) {
      error = formatApiError(err, "加载任务详情失败");
      detailOpen = false;
      return;
    }
    detail = data;
  }

  async function cancelJob(id: number) {
    const { error: err } = await api.POST("/api/admin/jobs/{id}/cancel", {
      params: { path: { id } },
    });
    if (err) {
      error = formatApiError(err, "取消任务失败");
      return;
    }
    feedback = `已请求取消任务 #${id}`;
    await load();
  }

  async function retryJob(id: number) {
    const { data, error: err } = await api.POST("/api/admin/jobs/{id}/retry", {
      params: { path: { id } },
    });
    if (err) {
      error = formatApiError(err, "重试任务失败");
      return;
    }
    feedback = `已提交重试任务 #${data?.job_id ?? ""}`;
    await load();
  }

  async function deleteJob(job: JobHistoryItem) {
    const isFailedImport =
      job.state === "failed" &&
      (job.kind === "import" || job.kind === "prepare_set");
    const msg = isFailedImport
      ? `确认删除任务 #${job.id}？若关联谱面集未就绪，将连带删除相关失败任务、未就绪索引与暂存文件；已就绪谱面集仅删除任务记录。`
      : `确认删除任务记录 #${job.id}？（不会删除谱面集索引与文件）`;
    if (!confirm(msg)) return;
    error = "";
    const { data, error: err } = await api.DELETE("/api/admin/jobs/{id}", {
      params: { path: { id: job.id } },
    });
    if (err || !data) {
      error = formatApiError(err, "删除任务失败");
      return;
    }
    const extras: string[] = [];
    if (data.deleted_jobs > 1)
      extras.push(`连带相关任务 ${data.deleted_jobs - 1}`);
    if (data.purged_set) extras.push("删除未就绪索引 1");
    if (data.deleted_files > 0) extras.push(`删除文件 ${data.deleted_files}`);
    feedback = `已删除任务 #${job.id}${extras.length ? ` (${extras.join(", ")})` : ""}`;
    await load();
  }

  function handleSearch(e: SubmitEvent) {
    e.preventDefault();
    load();
  }

  onMount(() => load());
</script>

<fieldset class="min-w-0 space-y-4" disabled={batchBusy}>
  <div
    class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between"
  >
    <form onsubmit={handleSearch} class="flex flex-wrap items-center gap-2">
      <Input placeholder="Set ID" class="w-28" bind:value={setIdFilter} />
      <Input
        placeholder="任务类型 (kind)"
        class="w-40"
        bind:value={kindFilter}
      />
      <select
        class="h-9 rounded-md border bg-background px-2.5 text-sm"
        value={stateFilter}
        onchange={(event) => {
          stateFilter = event.currentTarget.value;
          load();
        }}
      >
        <option value="">全部状态</option>
        <option value="queued">排队中</option>
        <option value="running">运行中</option>
        <option value="succeeded">成功</option>
        <option value="failed">失败</option>
        <option value="cancelled">已取消</option>
      </select>
      <label class="flex flex-wrap items-center gap-2 text-sm">
        创建开始
        <Input type="datetime-local" class="w-52" bind:value={fromFilter} />
      </label>
      <label class="flex flex-wrap items-center gap-2 text-sm">
        创建结束 (不含)
        <Input type="datetime-local" class="w-52" bind:value={toFilter} />
      </label>
      <Button type="submit" size="sm" variant="secondary">查询</Button>
    </form>
    <div class="flex flex-wrap items-center gap-2">
      {#if stateFilter === "failed"}
        <Button
          size="sm"
          variant="outline"
          disabled={loading || dirty}
          onclick={() => previewBatch("retry")}
        >
          <RotateCcw class="size-4" />批量重试
        </Button>
        <Button
          size="sm"
          variant="outline"
          disabled={loading || dirty}
          onclick={() => previewBatch("cleanup")}
        >
          <Eraser class="size-4" />批量清理暂存文件
        </Button>
      {/if}
      {#if stateFilter !== "running"}
        <Button
          size="sm"
          variant="destructive"
          disabled={loading || dirty}
          onclick={() => previewBatch("delete")}
        >
          <Trash2 class="size-4" />批量删除
        </Button>
      {/if}
      <Button
        size="sm"
        variant="ghost"
        onclick={() => load()}
        disabled={loading}
        title="刷新"
      >
        <RefreshCw class="size-4 {loading ? 'animate-spin' : ''}" />
      </Button>
    </div>
  </div>

  {#if feedback}
    <div role="status" class="rounded-md border bg-muted/50 px-3 py-2 text-sm">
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
          >暂无任务记录</Card.Content
        ></Card.Root
      >
    {:else}
      {#each items as job (job.id)}
        <Card.Root>
          <Card.Content class="space-y-2 p-3.5">
            <div class="flex items-center justify-between gap-2">
              <div class="flex items-center gap-2">
                <span class="font-mono text-xs text-muted-foreground"
                  >#{job.id}</span
                >
                <span class="text-sm font-medium">{job.kind}</span>
              </div>
              <Badge variant={statusVariant(job.state)} class="text-[10px]"
                >{job.state}</Badge
              >
            </div>
            <div
              class="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground"
            >
              <span>Set: {job.set_id ?? "-"} · 重试 {job.attempts}</span>
              <span>{formatDateTime(job.created_at)}</span>
            </div>
            <div class="flex justify-end gap-1.5 pt-1">
              <Button
                size="sm"
                variant="outline"
                onclick={() => openDetail(job.id)}
                class="h-7 gap-1 px-2 text-xs"
              >
                <Eye class="size-3.5" />
                详情
              </Button>
              {#if job.state === "queued" || job.state === "running"}
                <Button
                  size="sm"
                  variant="destructive"
                  onclick={() => cancelJob(job.id)}
                  class="h-7 px-2 text-xs"
                >
                  取消
                </Button>
              {/if}
              {#if job.state === "failed" || job.state === "cancelled"}
                <Button
                  size="sm"
                  variant="secondary"
                  onclick={() => retryJob(job.id)}
                  class="h-7 px-2 text-xs"
                >
                  重试
                </Button>
              {/if}
              {#if job.state !== "running"}
                <Button
                  size="sm"
                  variant="destructive"
                  onclick={() => deleteJob(job)}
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
            <Table.Head>ID</Table.Head>
            <Table.Head>类型</Table.Head>
            <Table.Head>状态</Table.Head>
            <Table.Head>Set ID</Table.Head>
            <Table.Head>重试</Table.Head>
            <Table.Head>创建时间</Table.Head>
            <Table.Head class="text-right">操作</Table.Head>
          </Table.Row>
        </Table.Header>
        <Table.Body>
          {#if loading && items.length === 0}
            <Table.Row>
              <Table.Cell
                colspan={7}
                class="py-8 text-center text-sm text-muted-foreground"
              >
                加载中...
              </Table.Cell>
            </Table.Row>
          {:else if items.length === 0}
            <Table.Row>
              <Table.Cell
                colspan={7}
                class="py-8 text-center text-sm text-muted-foreground"
              >
                暂无任务记录
              </Table.Cell>
            </Table.Row>
          {:else}
            {#each items as job (job.id)}
              <Table.Row>
                <Table.Cell class="font-mono text-xs">#{job.id}</Table.Cell>
                <Table.Cell class="text-xs font-medium">{job.kind}</Table.Cell>
                <Table.Cell>
                  <Badge variant={statusVariant(job.state)}>{job.state}</Badge>
                </Table.Cell>
                <Table.Cell class="font-mono text-xs"
                  >{job.set_id ?? "-"}</Table.Cell
                >
                <Table.Cell class="font-mono text-xs">{job.attempts}</Table.Cell
                >
                <Table.Cell class="text-xs text-muted-foreground"
                  >{formatDateTime(job.created_at)}</Table.Cell
                >
                <Table.Cell class="text-right">
                  <div class="flex justify-end gap-1">
                    <Button
                      size="sm"
                      variant="ghost"
                      onclick={() => openDetail(job.id)}
                      title="详情"
                    >
                      <Eye class="size-3.5" />
                    </Button>
                    {#if job.state === "queued" || job.state === "running"}
                      <Button
                        size="sm"
                        variant="ghost"
                        onclick={() => cancelJob(job.id)}
                        title="取消"
                      >
                        <XCircle class="size-3.5 text-destructive" />
                      </Button>
                    {/if}
                    {#if job.state === "failed" || job.state === "cancelled"}
                      <Button
                        size="sm"
                        variant="ghost"
                        onclick={() => retryJob(job.id)}
                        title="重试"
                      >
                        <RotateCcw class="size-3.5" />
                      </Button>
                    {/if}
                    {#if job.state !== "running"}
                      <Button
                        size="sm"
                        variant="ghost"
                        onclick={() => deleteJob(job)}
                        title="删除"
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

  {#if hasMore && nextCursor}
    <div class="flex justify-center">
      <Button
        variant="outline"
        size="sm"
        disabled={loading || dirty}
        onclick={() => load(nextCursor ?? undefined)}
      >
        加载更多
      </Button>
    </div>
  {/if}
</fieldset>

<Dialog.Root bind:open={confirmOpen}>
  <Dialog.Content>
    {#if batch}
      {@const cleanup = batch.action === "cleanup"}
      {@const del = batch.action === "delete"}
      <Dialog.Header>
        <Dialog.Title
          >{del
            ? "批量删除任务"
            : cleanup
              ? "清理失败任务的暂存文件"
              : "重试失败任务"}</Dialog.Title
        >
        <Dialog.Description>
          {batch.state
            ? `状态: ${STATE_LABELS[batch.state] ?? batch.state}`
            : "全部非运行中状态"}, {batch.kind ?? "全部类型"}, {batch.set_id
            ? `Set ID ${batch.set_id}`
            : "全部谱面集"}. 创建时间: {batch.from
            ? formatDateTime(batch.from)
            : "不限"} 至 {batch.to
            ? `${formatDateTime(batch.to)} (不含)`
            : "不限"}. 截至 {formatDateTime(batch.as_of)}, 跨页匹配 {matched} 条{del
            ? "可删除"
            : "失败"}任务{del ? "." : ", 保留原任务记录."}
        </Dialog.Description>
      </Dialog.Header>
      {#if del}
        <p class="text-sm text-destructive">
          将永久删除匹配的任务记录。已就绪谱面集以及成功/取消/排队任务仅删除任务记录，不删除文件与索引；仅未就绪的失败导入任务会连带删除相关失败任务、未就绪索引与暂存文件。
        </p>
      {:else if cleanup}
        <p class="text-sm text-destructive">
          将永久删除暂存文件, 包括原始上传包. 删除后无法直接重试对应的导入任务.
        </p>
      {:else}
        <p class="text-sm">
          为可重试的任务创建新任务, 请保持页面打开直到提交完成.
        </p>
      {/if}
      <Dialog.Footer>
        <Button variant="outline" onclick={() => (confirmOpen = false)}
          >取消</Button
        >
        <Button
          variant={cleanup || del ? "destructive" : "default"}
          onclick={runBatch}
        >
          {del ? "确认批量删除" : cleanup ? "确认删除暂存文件" : "确认重试"}
        </Button>
      </Dialog.Footer>
    {/if}
  </Dialog.Content>
</Dialog.Root>

<Dialog.Root bind:open={detailOpen}>
  <Dialog.Content class="max-h-[85vh] overflow-y-auto sm:max-w-2xl">
    <Dialog.Header>
      <Dialog.Title>任务详情 {detail ? `#${detail.job.id}` : ""}</Dialog.Title>
    </Dialog.Header>
    {#if detailLoading}
      <div class="py-6 text-center text-sm text-muted-foreground">
        加载中...
      </div>
    {:else if detail}
      <div class="space-y-4 text-xs">
        <div class="grid grid-cols-2 gap-2">
          <div class="rounded-md border p-2">
            <div class="text-muted-foreground">类型 / 状态</div>
            <div class="mt-0.5 font-medium">
              {detail.job.kind} · {detail.job.state}
            </div>
          </div>
          <div class="rounded-md border p-2">
            <div class="text-muted-foreground">尝试次数</div>
            <div class="mt-0.5 font-mono">{detail.job.attempts}</div>
          </div>
          <div class="rounded-md border p-2">
            <div class="text-muted-foreground">开始时间</div>
            <div class="mt-0.5">{formatDateTime(detail.job.started_at)}</div>
          </div>
          <div class="rounded-md border p-2">
            <div class="text-muted-foreground">结束时间</div>
            <div class="mt-0.5">{formatDateTime(detail.job.finished_at)}</div>
          </div>
        </div>

        {#if detail.job.error_summary}
          <div
            class="rounded-md border border-destructive p-2.5 text-destructive"
          >
            <div class="font-medium">错误摘要</div>
            <pre class="mt-1 whitespace-pre-wrap font-mono">{detail.job
                .error_summary}</pre>
          </div>
        {/if}

        {#if detail.managed_files.length > 0}
          <div class="space-y-1.5">
            <div class="font-medium text-muted-foreground">
              关联托管文件 ({detail.managed_files.length})
            </div>
            <div class="space-y-1">
              {#each detail.managed_files as mf (mf.id)}
                <div
                  class="flex items-center justify-between gap-2 rounded-md border px-2.5 py-1.5"
                >
                  <span class="truncate font-mono">{mf.rel_path}</span>
                  <span class="shrink-0 text-muted-foreground"
                    >{mf.status} · {formatBytes(mf.size)}</span
                  >
                </div>
              {/each}
            </div>
          </div>
        {/if}
      </div>
    {/if}
  </Dialog.Content>
</Dialog.Root>
