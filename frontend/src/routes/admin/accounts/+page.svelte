<script lang="ts">
  import { onMount } from "svelte";
  import { api, formatApiError } from "#lib/api/client";
  import type { components } from "#lib/api/schema.d.ts";
  import { formatDateTime, formatPercent, statusVariant } from "#lib/format";
  import * as Card from "#lib/components/ui/card";
  import * as Table from "#lib/components/ui/table";
  import * as Dialog from "#lib/components/ui/dialog";
  import { Button } from "#lib/components/ui/button";
  import { Input } from "#lib/components/ui/input";
  import { Label } from "#lib/components/ui/label";
  import { Badge } from "#lib/components/ui/badge";
  import { Progress } from "#lib/components/ui/progress";
  import { Checkbox } from "#lib/components/ui/checkbox";
  import { Textarea } from "#lib/components/ui/textarea";
  import { Plus, RefreshCw, Pencil, Trash2 } from "@lucide/svelte";

  type AccountSummary = components["schemas"]["AccountSummary"];

  let items = $state<AccountSummary[]>([]);
  let loading = $state(true);
  let error = $state("");
  let feedback = $state("");

  let createOpen = $state(false);
  let newName = $state("");
  let newLimit = $state("100");
  let newSession = $state("");
  let saving = $state(false);

  let editOpen = $state(false);
  let editing = $state<AccountSummary | null>(null);
  let editLimit = $state("");
  let editEnabled = $state(true);
  let editSession = $state("");

  async function load() {
    loading = true;
    error = "";
    const { data, error: err } = await api.GET("/api/admin/accounts", {
      params: { query: { page: 1, page_size: 100 } },
    });
    loading = false;
    if (err || !data) {
      error = formatApiError(err, "加载下载账号失败");
      return;
    }
    items = data.items;
  }

  async function handleCreate(e: SubmitEvent) {
    e.preventDefault();
    if (!newName.trim() || !newSession.trim()) {
      error = "请填写账号名称与会话凭据";
      return;
    }
    saving = true;
    error = "";
    const { error: err } = await api.POST("/api/admin/accounts", {
      body: {
        name: newName.trim(),
        daily_limit: Number(newLimit) || 100,
        session: newSession.trim(),
      },
    });
    saving = false;
    if (err) {
      error = formatApiError(err, "添加账号失败");
      return;
    }
    createOpen = false;
    newName = "";
    newSession = "";
    feedback = "账号已添加";
    await load();
  }

  function openEdit(acc: AccountSummary) {
    editing = acc;
    editLimit = String(acc.daily_limit);
    editEnabled = acc.enabled;
    editSession = "";
    editOpen = true;
  }

  async function handleUpdate(e: SubmitEvent) {
    e.preventDefault();
    if (!editing) return;
    saving = true;
    error = "";
    const body: Record<string, unknown> = {
      daily_limit: Number(editLimit) || editing.daily_limit,
      enabled: editEnabled,
    };
    if (editSession.trim()) {
      body.session = editSession.trim();
    }
    const { error: err } = await api.PATCH("/api/admin/accounts/{id}", {
      params: { path: { id: editing.id } },
      body: body as any,
    });
    saving = false;
    if (err) {
      error = formatApiError(err, "更新账号失败");
      return;
    }
    editOpen = false;
    feedback = "账号已更新";
    await load();
  }

  async function handleDelete(acc: AccountSummary) {
    if (!confirm(`确认删除下载账号「${acc.name}」？`)) return;
    const { error: err } = await api.DELETE("/api/admin/accounts/{id}", {
      params: { path: { id: acc.id } },
    });
    if (err) {
      error = formatApiError(err, "删除账号失败");
      return;
    }
    feedback = `已删除账号 ${acc.name}`;
    await load();
  }

  onMount(load);
</script>

<div class="space-y-4">
  <div class="flex flex-wrap items-center justify-between gap-2">
    <div class="text-sm text-muted-foreground">
      共 {items.length} 个下载账号（会话凭据永不回显）
    </div>
    <div class="flex items-center gap-2">
      <Button size="sm" onclick={() => (createOpen = true)} class="gap-1.5">
        <Plus class="size-3.5" />
        添加账号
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
          >暂无下载账号</Card.Content
        ></Card.Root
      >
    {:else}
      {#each items as acc (acc.id)}
        <Card.Root>
          <Card.Content class="space-y-2.5 p-3.5">
            <div class="flex items-center justify-between gap-2">
              <div>
                <span class="text-sm font-medium">{acc.name}</span>
                <span class="ml-1.5 font-mono text-xs text-muted-foreground"
                  >#{acc.id}</span
                >
              </div>
              <div class="flex items-center gap-1">
                <Badge
                  variant={acc.enabled ? "default" : "secondary"}
                  class="text-[10px]"
                >
                  {acc.enabled ? "启用" : "停用"}
                </Badge>
                <Badge variant={statusVariant(acc.status)} class="text-[10px]"
                  >{acc.status}</Badge
                >
              </div>
            </div>
            <div class="space-y-1">
              <div class="flex justify-between text-xs text-muted-foreground">
                <span>24h 额度: {acc.used} / {acc.daily_limit}</span>
                <span>剩余 {acc.remaining}</span>
              </div>
              <Progress value={formatPercent(acc.used, acc.daily_limit)} />
            </div>
            {#if acc.cooldown_until || acc.last_error}
              <div class="space-y-0.5 text-xs text-muted-foreground">
                {#if acc.cooldown_until}
                  <div>冷却至: {formatDateTime(acc.cooldown_until)}</div>
                {/if}
                {#if acc.last_error}
                  <div class="truncate text-destructive">
                    错误: {acc.last_error}
                  </div>
                {/if}
              </div>
            {/if}
            <div class="flex justify-end gap-1.5 pt-1">
              <Button
                size="sm"
                variant="outline"
                onclick={() => openEdit(acc)}
                class="h-7 gap-1 px-2 text-xs"
              >
                <Pencil class="size-3" />
                编辑
              </Button>
              <Button
                size="sm"
                variant="destructive"
                onclick={() => handleDelete(acc)}
                class="h-7 gap-1 px-2 text-xs"
              >
                <Trash2 class="size-3" />
                删除
              </Button>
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
            <Table.Head>名称</Table.Head>
            <Table.Head>状态</Table.Head>
            <Table.Head class="w-52">24h 额度使用</Table.Head>
            <Table.Head>冷却至</Table.Head>
            <Table.Head>最近错误</Table.Head>
            <Table.Head class="text-right">操作</Table.Head>
          </Table.Row>
        </Table.Header>
        <Table.Body>
          {#if loading && items.length === 0}
            <Table.Row>
              <Table.Cell
                colspan={6}
                class="py-8 text-center text-sm text-muted-foreground"
              >
                加载中...
              </Table.Cell>
            </Table.Row>
          {:else if items.length === 0}
            <Table.Row>
              <Table.Cell
                colspan={6}
                class="py-8 text-center text-sm text-muted-foreground"
              >
                暂无下载账号
              </Table.Cell>
            </Table.Row>
          {:else}
            {#each items as acc (acc.id)}
              <Table.Row>
                <Table.Cell class="font-medium">
                  <div>{acc.name}</div>
                  <div class="font-mono text-xs text-muted-foreground">
                    #{acc.id}
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <div class="flex flex-wrap gap-1">
                    <Badge variant={acc.enabled ? "default" : "secondary"}>
                      {acc.enabled ? "启用" : "停用"}
                    </Badge>
                    <Badge variant={statusVariant(acc.status)}
                      >{acc.status}</Badge
                    >
                  </div>
                </Table.Cell>
                <Table.Cell>
                  <div class="space-y-1">
                    <div
                      class="flex justify-between text-xs text-muted-foreground"
                    >
                      <span>{acc.used} / {acc.daily_limit}</span>
                      <span>剩余 {acc.remaining}</span>
                    </div>
                    <Progress
                      value={formatPercent(acc.used, acc.daily_limit)}
                    />
                  </div>
                </Table.Cell>
                <Table.Cell class="text-xs text-muted-foreground">
                  {formatDateTime(acc.cooldown_until)}
                </Table.Cell>
                <Table.Cell
                  class="max-w-xs truncate text-xs text-muted-foreground"
                  title={acc.last_error ?? ""}
                >
                  {acc.last_error || "-"}
                </Table.Cell>
                <Table.Cell class="text-right">
                  <div class="flex justify-end gap-1">
                    <Button
                      size="sm"
                      variant="ghost"
                      onclick={() => openEdit(acc)}
                      title="编辑"
                    >
                      <Pencil class="size-3.5" />
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      onclick={() => handleDelete(acc)}
                      title="删除"
                    >
                      <Trash2 class="size-3.5 text-destructive" />
                    </Button>
                  </div>
                </Table.Cell>
              </Table.Row>
            {/each}
          {/if}
        </Table.Body>
      </Table.Root>
    </div>
  </Card.Root>
</div>

<Dialog.Root bind:open={createOpen}>
  <Dialog.Content class="sm:max-w-md">
    <Dialog.Header>
      <Dialog.Title>添加下载账号</Dialog.Title>
      <Dialog.Description
        >填写账号标识、每日限额与 osu! 会话凭据</Dialog.Description
      >
    </Dialog.Header>
    <form onsubmit={handleCreate} class="space-y-4">
      <div class="space-y-2">
        <Label for="acc-name">账号名称</Label>
        <Input
          id="acc-name"
          bind:value={newName}
          placeholder="例如 account-1"
        />
      </div>
      <div class="space-y-2">
        <Label for="acc-limit">每日下载限额</Label>
        <Input id="acc-limit" type="number" bind:value={newLimit} />
      </div>
      <div class="space-y-2">
        <Label for="acc-session">会话凭据 (osu_session)</Label>
        <Textarea
          id="acc-session"
          rows={3}
          bind:value={newSession}
          placeholder="粘贴会话值"
        />
      </div>
      <Dialog.Footer>
        <Button
          type="button"
          variant="outline"
          onclick={() => (createOpen = false)}>取消</Button
        >
        <Button type="submit" disabled={saving}
          >{saving ? "提交中..." : "添加"}</Button
        >
      </Dialog.Footer>
    </form>
  </Dialog.Content>
</Dialog.Root>

<Dialog.Root bind:open={editOpen}>
  <Dialog.Content class="sm:max-w-md">
    <Dialog.Header>
      <Dialog.Title>编辑账号 {editing?.name ?? ""}</Dialog.Title>
    </Dialog.Header>
    <form onsubmit={handleUpdate} class="space-y-4">
      <div class="space-y-2">
        <Label for="edit-limit">每日下载限额</Label>
        <Input id="edit-limit" type="number" bind:value={editLimit} />
      </div>
      <div class="flex items-center gap-2">
        <Checkbox id="edit-enabled" bind:checked={editEnabled} />
        <Label for="edit-enabled">启用该账号</Label>
      </div>
      <div class="space-y-2">
        <Label for="edit-session">更新会话凭据（留空表示不修改）</Label>
        <Textarea
          id="edit-session"
          rows={3}
          bind:value={editSession}
          placeholder="留空不修改"
        />
      </div>
      <Dialog.Footer>
        <Button
          type="button"
          variant="outline"
          onclick={() => (editOpen = false)}>取消</Button
        >
        <Button type="submit" disabled={saving}>保存</Button>
      </Dialog.Footer>
    </form>
  </Dialog.Content>
</Dialog.Root>
