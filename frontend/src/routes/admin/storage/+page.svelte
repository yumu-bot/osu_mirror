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
  import { loadPageState, savePageState } from "#lib/stores/pageState";
  import * as Card from "#lib/components/ui/card";
  import * as Table from "#lib/components/ui/table";
  import * as Tabs from "#lib/components/ui/tabs";
  import { Button } from "#lib/components/ui/button";
  import { Badge } from "#lib/components/ui/badge";
  import { RefreshCw, Trash2 } from "@lucide/svelte";

  type StorageStats = components["schemas"]["StorageStats"];
  type CleanupPreview = components["schemas"]["CleanupPreview"];
  type CleanupHistoryItem = components["schemas"]["CleanupHistoryItem"];
  type BlobInfo = components["schemas"]["BlobInfo"];
  type ManagedFileInfo = components["schemas"]["ManagedFileInfo"];

  let stats = $state<StorageStats | null>(null);
  let preview = $state<CleanupPreview | null>(null);
  let history = $state<CleanupHistoryItem[]>([]);
  let blobs = $state<BlobInfo[]>([]);
  let managedFiles = $state<ManagedFileInfo[]>([]);
  let loading = $state(true);
  let cleanupLoading = $state(false);
  const STATE_KEY = "storage";
  let activeTab = $state(
    loadPageState(STATE_KEY, { activeTab: "history" }).activeTab,
  );

  let error = $state("");
  let feedback = $state("");

  async function load() {
    loading = true;
    error = "";
    const [statsRes, previewRes, histRes, blobsRes, mfRes] = await Promise.all([
      api.GET("/api/admin/stats/storage"),
      api.GET("/api/admin/cleanup/preview"),
      api.GET("/api/admin/cleanup/history", {
        params: { query: { limit: 20 } },
      }),
      api.GET("/api/admin/blobs", { params: { query: { limit: 30 } } }),
      api.GET("/api/admin/managed-files", { params: { query: { limit: 30 } } }),
    ]);
    loading = false;
    if (statsRes.error) {
      error = formatApiError(statsRes.error, "加载存储统计失败");
      return;
    }
    stats = statsRes.data ?? null;
    preview = previewRes.data ?? null;
    history = histRes.data?.items ?? [];
    blobs = blobsRes.data?.items ?? [];
    managedFiles = mfRes.data?.items ?? [];
  }

  async function triggerCleanup() {
    if (!confirm("确认立即提交一次存储清理任务？")) return;
    cleanupLoading = true;
    error = "";
    const { data, error: err } = await api.POST("/api/admin/cleanup");
    cleanupLoading = false;
    if (err) {
      error = formatApiError(err, "提交清理任务失败");
      return;
    }
    feedback = `已提交清理任务 #${data?.job_id ?? ""}`;
    await load();
  }

  onMount(load);
</script>

<div class="space-y-5">
  <div class="flex flex-wrap items-center justify-between gap-2">
    <div class="text-sm text-muted-foreground">存储空间统计与垃圾回收管理</div>
    <div class="flex items-center gap-2">
      <Button
        size="sm"
        variant="destructive"
        onclick={triggerCleanup}
        disabled={cleanupLoading}
        class="gap-1.5"
      >
        <Trash2 class="size-3.5" />
        {cleanupLoading ? "提交中..." : "执行清理"}
      </Button>
      <Button
        size="sm"
        variant="outline"
        onclick={load}
        disabled={loading}
        class="gap-1.5"
      >
        <RefreshCw class="size-3.5 {loading ? 'animate-spin' : ''}" />
        刷新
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

  {#if stats}
    <div class="grid gap-3 sm:grid-cols-2 lg:grid-cols-4">
      <Card.Root>
        <Card.Header class="pb-2"
          ><Card.Title class="text-sm text-muted-foreground"
            >Blob 总占用</Card.Title
          ></Card.Header
        >
        <Card.Content>
          <div class="text-2xl font-bold">
            {formatBytes(stats.blobs.bytes_present)}
          </div>
          <p class="mt-1 text-xs text-muted-foreground">
            存在 {formatNumber(stats.blobs.present)} · 无引用 {formatNumber(
              stats.blobs.unreferenced,
            )}
          </p>
        </Card.Content>
      </Card.Root>
      <Card.Root>
        <Card.Header class="pb-2"
          ><Card.Title class="text-sm text-muted-foreground"
            >可回收估算</Card.Title
          ></Card.Header
        >
        <Card.Content>
          <div class="text-2xl font-bold">
            {formatBytes(
              preview?.total_bytes ?? stats.blobs.bytes_unreferenced,
            )}
          </div>
          <p class="mt-1 text-xs text-muted-foreground">
            候选对象 {formatNumber(preview?.total_candidates ?? 0)}
          </p>
        </Card.Content>
      </Card.Root>
      <Card.Root>
        <Card.Header class="pb-2"
          ><Card.Title class="text-sm text-muted-foreground"
            >托管文件</Card.Title
          ></Card.Header
        >
        <Card.Content>
          <div class="text-2xl font-bold">
            {formatBytes(stats.managed_files.bytes_present)}
          </div>
          <p class="mt-1 text-xs text-muted-foreground">
            活跃 {formatNumber(stats.managed_files.active)} · 过期 {formatNumber(
              stats.managed_files.expired,
            )}
          </p>
        </Card.Content>
      </Card.Root>
      <Card.Root>
        <Card.Header class="pb-2"
          ><Card.Title class="text-sm text-muted-foreground"
            >索引引用</Card.Title
          ></Card.Header
        >
        <Card.Content>
          <div class="text-2xl font-bold">
            {formatNumber(stats.references.files)}
          </div>
          <p class="mt-1 text-xs text-muted-foreground">
            逻辑大小 {formatBytes(stats.references.file_bytes)}
          </p>
        </Card.Content>
      </Card.Root>
    </div>
  {/if}

  <Tabs.Root
    bind:value={activeTab}
    onValueChange={(v) => savePageState(STATE_KEY, { activeTab: v })}
  >
    <Tabs.List class="grid w-full grid-cols-3 sm:inline-flex sm:w-auto">
      <Tabs.Trigger value="history" class="text-xs sm:text-sm"
        >清理历史 ({history.length})</Tabs.Trigger
      >
      <Tabs.Trigger value="blobs" class="text-xs sm:text-sm"
        >Blobs ({blobs.length})</Tabs.Trigger
      >
      <Tabs.Trigger value="managed" class="text-xs sm:text-sm"
        >托管文件 ({managedFiles.length})</Tabs.Trigger
      >
    </Tabs.List>

    <Tabs.Content value="history" class="mt-4">
      <div class="space-y-2.5 md:hidden">
        {#if history.length === 0}
          <Card.Root
            ><Card.Content
              class="py-6 text-center text-sm text-muted-foreground"
              >暂无清理历史</Card.Content
            ></Card.Root
          >
        {:else}
          {#each history as h (h.job_id)}
            <Card.Root>
              <Card.Content class="space-y-1.5 p-3.5 text-xs">
                <div class="flex items-center justify-between">
                  <span class="font-mono font-medium">#{h.job_id}</span>
                  <Badge variant={statusVariant(h.state)} class="text-[10px]"
                    >{h.state}</Badge
                  >
                </div>
                <div class="flex justify-between text-muted-foreground">
                  <span
                    >扫描/删除: {h.report
                      ? `${h.report.scanned} / ${h.report.deleted}`
                      : "-"}</span
                  >
                  <span class="font-mono"
                    >释放 {h.report
                      ? formatBytes(h.report.released_bytes)
                      : "-"}</span
                  >
                </div>
                <div class="text-muted-foreground">
                  {formatDateTime(h.finished_at)}
                </div>
              </Card.Content>
            </Card.Root>
          {/each}
        {/if}
      </div>

      <Card.Root class="hidden md:block">
        <div class="overflow-x-auto">
          <Table.Root>
            <Table.Header>
              <Table.Row>
                <Table.Head>任务 ID</Table.Head>
                <Table.Head>状态</Table.Head>
                <Table.Head class="text-right">扫描 / 删除</Table.Head>
                <Table.Head class="text-right">释放空间</Table.Head>
                <Table.Head>完成时间</Table.Head>
              </Table.Row>
            </Table.Header>
            <Table.Body>
              {#if history.length === 0}
                <Table.Row>
                  <Table.Cell
                    colspan={5}
                    class="py-6 text-center text-sm text-muted-foreground"
                    >暂无清理历史</Table.Cell
                  >
                </Table.Row>
              {:else}
                {#each history as h (h.job_id)}
                  <Table.Row>
                    <Table.Cell class="font-mono text-xs"
                      >#{h.job_id}</Table.Cell
                    >
                    <Table.Cell
                      ><Badge variant={statusVariant(h.state)}>{h.state}</Badge
                      ></Table.Cell
                    >
                    <Table.Cell class="text-right font-mono text-xs">
                      {h.report
                        ? `${h.report.scanned} / ${h.report.deleted}`
                        : "-"}
                    </Table.Cell>
                    <Table.Cell class="text-right font-mono text-xs">
                      {h.report ? formatBytes(h.report.released_bytes) : "-"}
                    </Table.Cell>
                    <Table.Cell class="text-xs text-muted-foreground"
                      >{formatDateTime(h.finished_at)}</Table.Cell
                    >
                  </Table.Row>
                {/each}
              {/if}
            </Table.Body>
          </Table.Root>
        </div>
      </Card.Root>
    </Tabs.Content>

    <Tabs.Content value="blobs" class="mt-4">
      <div class="space-y-2.5 md:hidden">
        {#each blobs as b (b.hash)}
          <Card.Root>
            <Card.Content class="space-y-1.5 p-3.5 text-xs">
              <div class="flex items-center justify-between gap-2">
                <span class="truncate font-mono font-medium">{b.hash}</span>
                <Badge
                  variant={statusVariant(b.status)}
                  class="shrink-0 text-[10px]">{b.status}</Badge
                >
              </div>
              <div class="flex justify-between text-muted-foreground">
                <span>引用: {b.file_refs}/{b.beatmap_refs}/{b.job_refs}</span>
                <span class="font-mono">{formatBytes(b.size)}</span>
              </div>
              <div class="text-muted-foreground">
                {formatDateTime(b.created_at)}
              </div>
            </Card.Content>
          </Card.Root>
        {/each}
      </div>

      <Card.Root class="hidden md:block">
        <div class="overflow-x-auto">
          <Table.Root>
            <Table.Header>
              <Table.Row>
                <Table.Head>Hash</Table.Head>
                <Table.Head>状态</Table.Head>
                <Table.Head class="text-right">大小</Table.Head>
                <Table.Head class="text-right">引用 (文件/谱面/任务)</Table.Head
                >
                <Table.Head>创建时间</Table.Head>
              </Table.Row>
            </Table.Header>
            <Table.Body>
              {#each blobs as b (b.hash)}
                <Table.Row>
                  <Table.Cell
                    class="max-w-[200px] truncate font-mono text-xs"
                    title={b.hash}>{b.hash}</Table.Cell
                  >
                  <Table.Cell
                    ><Badge variant={statusVariant(b.status)}>{b.status}</Badge
                    ></Table.Cell
                  >
                  <Table.Cell class="text-right font-mono text-xs"
                    >{formatBytes(b.size)}</Table.Cell
                  >
                  <Table.Cell class="text-right font-mono text-xs">
                    {b.file_refs} / {b.beatmap_refs} / {b.job_refs}
                  </Table.Cell>
                  <Table.Cell class="text-xs text-muted-foreground"
                    >{formatDateTime(b.created_at)}</Table.Cell
                  >
                </Table.Row>
              {/each}
            </Table.Body>
          </Table.Root>
        </div>
      </Card.Root>
    </Tabs.Content>

    <Tabs.Content value="managed" class="mt-4">
      <div class="space-y-2.5 md:hidden">
        {#each managedFiles as mf (mf.id)}
          <Card.Root>
            <Card.Content class="space-y-1.5 p-3.5 text-xs">
              <div class="break-all font-mono font-medium">
                #{mf.id}
                {mf.rel_path}
              </div>
              <div class="flex items-center justify-between gap-2">
                <div class="flex gap-1">
                  <Badge variant="outline" class="text-[10px]"
                    >{mf.category}</Badge
                  >
                  <Badge variant={statusVariant(mf.status)} class="text-[10px]"
                    >{mf.status}</Badge
                  >
                </div>
                <span class="font-mono text-muted-foreground"
                  >{formatBytes(mf.size)}</span
                >
              </div>
              <div class="text-muted-foreground">
                过期: {formatDateTime(mf.expires_at)}
              </div>
            </Card.Content>
          </Card.Root>
        {/each}
      </div>

      <Card.Root class="hidden md:block">
        <div class="overflow-x-auto">
          <Table.Root>
            <Table.Header>
              <Table.Row>
                <Table.Head>ID</Table.Head>
                <Table.Head>路径</Table.Head>
                <Table.Head>分类 / 状态</Table.Head>
                <Table.Head class="text-right">大小</Table.Head>
                <Table.Head>过期时间</Table.Head>
              </Table.Row>
            </Table.Header>
            <Table.Body>
              {#each managedFiles as mf (mf.id)}
                <Table.Row>
                  <Table.Cell class="font-mono text-xs">#{mf.id}</Table.Cell>
                  <Table.Cell
                    class="max-w-xs truncate font-mono text-xs"
                    title={mf.rel_path}>{mf.rel_path}</Table.Cell
                  >
                  <Table.Cell>
                    <div class="flex gap-1">
                      <Badge variant="outline">{mf.category}</Badge>
                      <Badge variant={statusVariant(mf.status)}
                        >{mf.status}</Badge
                      >
                    </div>
                  </Table.Cell>
                  <Table.Cell class="text-right font-mono text-xs"
                    >{formatBytes(mf.size)}</Table.Cell
                  >
                  <Table.Cell class="text-xs text-muted-foreground"
                    >{formatDateTime(mf.expires_at)}</Table.Cell
                  >
                </Table.Row>
              {/each}
            </Table.Body>
          </Table.Root>
        </div>
      </Card.Root>
    </Tabs.Content>
  </Tabs.Root>
</div>
