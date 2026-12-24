<script lang="ts">
  import type { components } from "#lib/api/schema.d.ts";
  import { formatNumber } from "#lib/format";
  import { Button } from "#lib/components/ui/button";
  import { Input } from "#lib/components/ui/input";
  import { ChevronLeft, ChevronRight } from "@lucide/svelte";

  type CatalogPagination = components["schemas"]["CatalogPagination"];

  const PRESETS = [10, 20, 50, 100];

  interface Props {
    pagination: CatalogPagination;
    pageNum: number;
    pageSize: number;
    loading?: boolean;
    onPageChange: (page: number) => void;
    onPageSizeChange: (size: number) => void;
    onError?: (msg: string) => void;
  }

  let {
    pagination,
    pageNum,
    pageSize,
    loading = false,
    onPageChange,
    onPageSizeChange,
    onError,
  }: Props = $props();

  let customMode = $state(false);
  let customSizeInput = $state<number>();
  let jumpPageInput = $state<number>();

  let isCustomSize = $derived(!PRESETS.includes(pageSize));
  let selectValue = $derived(
    customMode || isCustomSize ? "custom" : String(pageSize),
  );

  function handleSelectChange(e: Event) {
    const val = (e.currentTarget as HTMLSelectElement).value;
    if (val === "custom") {
      customMode = true;
      customSizeInput = pageSize;
      return;
    }
    customMode = false;
    const parsed = Number(val);
    if (Number.isInteger(parsed) && parsed > 0) {
      onPageSizeChange(parsed);
    }
  }

  function handleCustomSizeSubmit(e: SubmitEvent) {
    e.preventDefault();
    const parsed = Number(customSizeInput);
    if (!Number.isInteger(parsed) || parsed < 1) {
      onError?.("每页数量必须是大于 0 的整数");
      return;
    }
    customMode = false;
    onPageSizeChange(parsed);
  }

  function handleJumpPage(e: SubmitEvent) {
    e.preventDefault();
    const maxPage = Math.max(1, pagination.total_pages);
    const target = Number(jumpPageInput);
    if (!Number.isInteger(target) || target < 1 || target > maxPage) {
      onError?.(`请输入 1 到 ${maxPage} 之间的页码`);
      return;
    }
    jumpPageInput = undefined;
    onPageChange(target);
  }
</script>

<div
  class="flex flex-col gap-3 text-sm text-muted-foreground sm:flex-row sm:items-center sm:justify-between"
>
  <div class="flex flex-wrap items-center gap-2">
    <span>
      共 {formatNumber(pagination.total)} 条 · 第 {pagination.page} / {Math.max(
        1,
        pagination.total_pages,
      )} 页
    </span>
    <select
      class="h-8 rounded-md border bg-background px-2 text-xs text-foreground"
      value={selectValue}
      onchange={handleSelectChange}
      disabled={loading}
    >
      {#each PRESETS as preset (preset)}
        <option value={String(preset)}>{preset} 条/页</option>
      {/each}
      <option value="custom">
        {isCustomSize ? `自定义 (${pageSize} 条/页)` : "自定义..."}
      </option>
    </select>
    {#if customMode || isCustomSize}
      <form onsubmit={handleCustomSizeSubmit} class="flex items-center gap-1.5">
        <Input
          type="number"
          min={1}
          placeholder={String(pageSize)}
          class="h-8 w-20 px-2 text-xs text-foreground"
          bind:value={customSizeInput}
          onfocus={() => {
            if (!customSizeInput) customSizeInput = pageSize;
          }}
        />
        <Button
          type="submit"
          size="sm"
          variant="secondary"
          class="h-8 px-2.5 text-xs"
          disabled={loading}
        >
          应用
        </Button>
      </form>
    {/if}
  </div>

  <div class="flex flex-wrap items-center gap-2">
    <Button
      size="sm"
      variant="outline"
      disabled={pageNum <= 1 || loading}
      onclick={() => onPageChange(pageNum - 1)}
    >
      <ChevronLeft class="size-4" />
      上一页
    </Button>
    <Button
      size="sm"
      variant="outline"
      disabled={pageNum >= pagination.total_pages || loading}
      onclick={() => onPageChange(pageNum + 1)}
    >
      下一页
      <ChevronRight class="size-4" />
    </Button>
    <form onsubmit={handleJumpPage} class="flex items-center gap-1.5">
      <Input
        type="number"
        min={1}
        max={Math.max(1, pagination.total_pages)}
        placeholder="页码"
        class="h-8 w-16 px-2 text-xs"
        bind:value={jumpPageInput}
      />
      <Button
        type="submit"
        size="sm"
        variant="secondary"
        class="h-8 px-2.5 text-xs"
        disabled={loading}
      >
        跳转
      </Button>
    </form>
  </div>
</div>
