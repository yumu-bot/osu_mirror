<script lang="ts">
  import { onMount } from "svelte";
  import { api, formatApiError } from "#lib/api/client";
  import type { components } from "#lib/api/schema.d.ts";
  import { formatBytes, formatDateTime, statusVariant } from "#lib/format";
  import { loadPageState, savePageState } from "#lib/stores/pageState";
  import * as Card from "#lib/components/ui/card";
  import * as Table from "#lib/components/ui/table";
  import * as Tabs from "#lib/components/ui/tabs";
  import { Button } from "#lib/components/ui/button";
  import { Badge } from "#lib/components/ui/badge";
  import { RefreshCw } from "@lucide/svelte";

  type AdminEventItem = components["schemas"]["AdminEventItem"];
  type DownloadEventInfo = components["schemas"]["DownloadEventInfo"];
  type ApiQueryInfo = components["schemas"]["ApiQueryInfo"];
  type ApiRequestEventInfo = components["schemas"]["ApiRequestEventInfo"];

  let adminEvents = $state<AdminEventItem[]>([]);
  let downloadEvents = $state<DownloadEventInfo[]>([]);
  let apiQueries = $state<ApiQueryInfo[]>([]);
  let apiRequests = $state<ApiRequestEventInfo[]>([]);
  let loading = $state(true);
  const STATE_KEY = "logs";
  let activeTab = $state(
    loadPageState(STATE_KEY, { activeTab: "audit" }).activeTab,
  );

  let error = $state("");

  async function load() {
    loading = true;
    error = "";
    const [adminRes, dlRes, qRes, reqRes] = await Promise.all([
      api.GET("/api/admin/admin-events", { params: { query: { limit: 40 } } }),
      api.GET("/api/admin/download-events", {
        params: { query: { limit: 40 } },
      }),
      api.GET("/api/admin/api-queries", { params: { query: { limit: 40 } } }),
      api.GET("/api/admin/api-request-events", {
        params: { query: { limit: 40 } },
      }),
    ]);
    loading = false;
    if (adminRes.error) {
      error = formatApiError(adminRes.error, "加载日志数据失败");
      return;
    }
    adminEvents = adminRes.data?.items ?? [];
    downloadEvents = dlRes.data?.items ?? [];
    apiQueries = qRes.data?.items ?? [];
    apiRequests = reqRes.data?.items ?? [];
  }

  onMount(load);
</script>

<div class="space-y-4">
  <div class="flex items-center justify-between gap-2">
    <div class="text-sm text-muted-foreground">
      审计记录、上游下载事件与 API 请求历史
    </div>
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

  {#if error}
    <div
      class="rounded-md border border-destructive px-3 py-2 text-sm text-destructive"
    >
      {error}
    </div>
  {/if}

  <Tabs.Root
    bind:value={activeTab}
    onValueChange={(v) => savePageState(STATE_KEY, { activeTab: v })}
  >
    <Tabs.List class="grid w-full grid-cols-2 gap-1 sm:inline-flex sm:w-auto">
      <Tabs.Trigger value="audit" class="text-xs sm:text-sm"
        >审计 ({adminEvents.length})</Tabs.Trigger
      >
      <Tabs.Trigger value="downloads" class="text-xs sm:text-sm"
        >下载 ({downloadEvents.length})</Tabs.Trigger
      >
      <Tabs.Trigger value="queries" class="text-xs sm:text-sm"
        >API 查询 ({apiQueries.length})</Tabs.Trigger
      >
      <Tabs.Trigger value="requests" class="text-xs sm:text-sm"
        >API 请求 ({apiRequests.length})</Tabs.Trigger
      >
    </Tabs.List>

    <Tabs.Content value="audit" class="mt-4">
      <div class="space-y-2.5 md:hidden">
        {#each adminEvents as ev (ev.id)}
          <Card.Root>
            <Card.Content class="space-y-1.5 p-3.5 text-xs">
              <div class="flex items-center justify-between gap-2">
                <span class="font-medium">{ev.action}</span>
                <Badge variant={statusVariant(ev.result)} class="text-[10px]"
                  >{ev.result}</Badge
                >
              </div>
              <div class="flex justify-between text-muted-foreground">
                <span class="font-mono"
                  >#{ev.id} · {ev.object_type} #{ev.object_id ?? "-"}</span
                >
                <span>{formatDateTime(ev.at)}</span>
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
                <Table.Head>操作</Table.Head>
                <Table.Head>对象</Table.Head>
                <Table.Head>结果</Table.Head>
                <Table.Head>时间</Table.Head>
              </Table.Row>
            </Table.Header>
            <Table.Body>
              {#each adminEvents as ev (ev.id)}
                <Table.Row>
                  <Table.Cell class="font-mono text-xs">#{ev.id}</Table.Cell>
                  <Table.Cell class="text-xs font-medium"
                    >{ev.action}</Table.Cell
                  >
                  <Table.Cell class="font-mono text-xs"
                    >{ev.object_type} #{ev.object_id ?? "-"}</Table.Cell
                  >
                  <Table.Cell
                    ><Badge variant={statusVariant(ev.result)}
                      >{ev.result}</Badge
                    ></Table.Cell
                  >
                  <Table.Cell class="text-xs text-muted-foreground"
                    >{formatDateTime(ev.at)}</Table.Cell
                  >
                </Table.Row>
              {/each}
            </Table.Body>
          </Table.Root>
        </div>
      </Card.Root>
    </Tabs.Content>

    <Tabs.Content value="downloads" class="mt-4">
      <div class="space-y-2.5 md:hidden">
        {#each downloadEvents as ev (ev.id)}
          <Card.Root>
            <Card.Content class="space-y-1.5 p-3.5 text-xs">
              <div class="flex items-center justify-between gap-2">
                <span class="font-medium"
                  >{ev.account_name || `#${ev.account_id}`}</span
                >
                <Badge variant={statusVariant(ev.state)} class="text-[10px]"
                  >{ev.state}</Badge
                >
              </div>
              <div class="flex justify-between text-muted-foreground">
                <span class="font-mono"
                  >#{ev.id} · Set {ev.beatmapset_id ?? "-"}</span
                >
                <span class="font-mono">{formatBytes(ev.bytes)}</span>
              </div>
              <div class="text-muted-foreground">
                {formatDateTime(ev.reserved_at)}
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
                <Table.Head>账号</Table.Head>
                <Table.Head>Set ID</Table.Head>
                <Table.Head>状态</Table.Head>
                <Table.Head class="text-right">字节</Table.Head>
                <Table.Head>时间</Table.Head>
              </Table.Row>
            </Table.Header>
            <Table.Body>
              {#each downloadEvents as ev (ev.id)}
                <Table.Row>
                  <Table.Cell class="font-mono text-xs">#{ev.id}</Table.Cell>
                  <Table.Cell class="text-xs"
                    >{ev.account_name || `#${ev.account_id}`}</Table.Cell
                  >
                  <Table.Cell class="font-mono text-xs"
                    >{ev.beatmapset_id ?? "-"}</Table.Cell
                  >
                  <Table.Cell
                    ><Badge variant={statusVariant(ev.state)}>{ev.state}</Badge
                    ></Table.Cell
                  >
                  <Table.Cell class="text-right font-mono text-xs"
                    >{formatBytes(ev.bytes)}</Table.Cell
                  >
                  <Table.Cell class="text-xs text-muted-foreground"
                    >{formatDateTime(ev.reserved_at)}</Table.Cell
                  >
                </Table.Row>
              {/each}
            </Table.Body>
          </Table.Root>
        </div>
      </Card.Root>
    </Tabs.Content>

    <Tabs.Content value="queries" class="mt-4">
      <div class="space-y-2.5 md:hidden">
        {#each apiQueries as q (q.id)}
          <Card.Root>
            <Card.Content class="space-y-1.5 p-3.5 text-xs">
              <div class="flex items-center justify-between gap-2">
                <span class="font-medium">{q.kind}</span>
                <Badge variant={statusVariant(q.state)} class="text-[10px]"
                  >{q.state}</Badge
                >
              </div>
              <div class="flex justify-between text-muted-foreground">
                <span class="font-mono"
                  >#{q.id} · Set {q.set_id ?? "-"} / BM {q.beatmap_id ??
                    "-"}</span
                >
                <span>{formatDateTime(q.requested_at)}</span>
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
                <Table.Head>类型</Table.Head>
                <Table.Head>状态</Table.Head>
                <Table.Head>Set / Beatmap</Table.Head>
                <Table.Head>请求时间</Table.Head>
              </Table.Row>
            </Table.Header>
            <Table.Body>
              {#each apiQueries as q (q.id)}
                <Table.Row>
                  <Table.Cell class="font-mono text-xs">#{q.id}</Table.Cell>
                  <Table.Cell class="text-xs font-medium">{q.kind}</Table.Cell>
                  <Table.Cell
                    ><Badge variant={statusVariant(q.state)}>{q.state}</Badge
                    ></Table.Cell
                  >
                  <Table.Cell class="font-mono text-xs"
                    >{q.set_id ?? "-"} / {q.beatmap_id ?? "-"}</Table.Cell
                  >
                  <Table.Cell class="text-xs text-muted-foreground"
                    >{formatDateTime(q.requested_at)}</Table.Cell
                  >
                </Table.Row>
              {/each}
            </Table.Body>
          </Table.Root>
        </div>
      </Card.Root>
    </Tabs.Content>

    <Tabs.Content value="requests" class="mt-4">
      <div class="space-y-2.5 md:hidden">
        {#each apiRequests as r (r.id)}
          <Card.Root>
            <Card.Content class="space-y-1.5 p-3.5 text-xs">
              <div class="flex items-center justify-between gap-2">
                <span class="font-medium">{r.source}</span>
                <Badge variant={statusVariant(r.state)} class="text-[10px]"
                  >{r.state}</Badge
                >
              </div>
              <div class="flex justify-between text-muted-foreground">
                <span class="font-mono"
                  >#{r.id} · Query #{r.query_id ?? "-"}</span
                >
                <span>{formatDateTime(r.reserved_at)}</span>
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
                <Table.Head>Query ID</Table.Head>
                <Table.Head>来源</Table.Head>
                <Table.Head>状态</Table.Head>
                <Table.Head>时间</Table.Head>
              </Table.Row>
            </Table.Header>
            <Table.Body>
              {#each apiRequests as r (r.id)}
                <Table.Row>
                  <Table.Cell class="font-mono text-xs">#{r.id}</Table.Cell>
                  <Table.Cell class="font-mono text-xs"
                    >#{r.query_id ?? "-"}</Table.Cell
                  >
                  <Table.Cell class="text-xs">{r.source}</Table.Cell>
                  <Table.Cell
                    ><Badge variant={statusVariant(r.state)}>{r.state}</Badge
                    ></Table.Cell
                  >
                  <Table.Cell class="text-xs text-muted-foreground"
                    >{formatDateTime(r.reserved_at)}</Table.Cell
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
