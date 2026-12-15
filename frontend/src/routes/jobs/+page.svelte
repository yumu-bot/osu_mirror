<script lang="ts">
	import { onMount } from 'svelte';
	import { api, formatApiError } from '#lib/api/client';
	import type { components } from '#lib/api/schema.d.ts';
	import { formatBytes, formatDateTime, statusVariant } from '#lib/format';
	import * as Card from '#lib/components/ui/card';
	import * as Table from '#lib/components/ui/table';
	import * as Dialog from '#lib/components/ui/dialog';
	import { Button } from '#lib/components/ui/button';
	import { Input } from '#lib/components/ui/input';
	import { Badge } from '#lib/components/ui/badge';
	import { RefreshCw, RotateCcw, XCircle, Eye } from '@lucide/svelte';

	type JobHistoryItem = components['schemas']['JobHistoryItem'];
	type JobHistoryDetail = components['schemas']['JobHistoryDetail'];

	let items = $state<JobHistoryItem[]>([]);
	let nextCursor = $state<number | null>(null);
	let hasMore = $state(false);
	let loading = $state(true);
	let error = $state('');
	let feedback = $state('');

	let kindFilter = $state('');
	let stateFilter = $state('');
	let setIdFilter = $state('');

	let detailOpen = $state(false);
	let detail = $state<JobHistoryDetail | null>(null);
	let detailLoading = $state(false);

	async function load(cursor?: number) {
		loading = true;
		error = '';
		const query: Record<string, unknown> = { limit: 30 };
		if (cursor) query.cursor = cursor;
		if (kindFilter.trim()) query.kind = kindFilter.trim();
		if (stateFilter) query.state = stateFilter;
		if (setIdFilter.trim() && Number.isInteger(Number(setIdFilter.trim()))) {
			query.set_id = Number(setIdFilter.trim());
		}

		const { data, error: err } = await api.GET('/api/admin/jobs', {
			params: { query: query as any }
		});
		loading = false;
		if (err || !data) {
			error = formatApiError(err, '加载任务列表失败');
			return;
		}
		items = cursor ? [...items, ...data.items] : data.items;
		nextCursor = data.pagination.next_cursor ?? null;
		hasMore = data.pagination.has_more;
	}

	async function openDetail(id: number) {
		detailOpen = true;
		detail = null;
		detailLoading = true;
		const { data, error: err } = await api.GET('/api/admin/jobs/{id}', {
			params: { path: { id } }
		});
		detailLoading = false;
		if (err || !data) {
			error = formatApiError(err, '加载任务详情失败');
			detailOpen = false;
			return;
		}
		detail = data;
	}

	async function cancelJob(id: number) {
		const { error: err } = await api.POST('/api/admin/jobs/{id}/cancel', {
			params: { path: { id } }
		});
		if (err) {
			error = formatApiError(err, '取消任务失败');
			return;
		}
		feedback = `已请求取消任务 #${id}`;
		await load();
	}

	async function retryJob(id: number) {
		const { data, error: err } = await api.POST('/api/admin/jobs/{id}/retry', {
			params: { path: { id } }
		});
		if (err) {
			error = formatApiError(err, '重试任务失败');
			return;
		}
		feedback = `已提交重试任务 #${data?.job_id ?? ''}`;
		await load();
	}

	function handleSearch(e: SubmitEvent) {
		e.preventDefault();
		load();
	}

	onMount(() => load());
</script>

<div class="space-y-4">
	<div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
		<form onsubmit={handleSearch} class="flex flex-wrap items-center gap-2">
			<Input placeholder="Set ID" class="w-28" bind:value={setIdFilter} />
			<Input placeholder="任务类型 (kind)" class="w-40" bind:value={kindFilter} />
			<select
				class="h-9 rounded-md border bg-background px-2.5 text-sm"
				bind:value={stateFilter}
				onchange={() => load()}
			>
				<option value="">全部状态</option>
				<option value="queued">排队中</option>
				<option value="running">运行中</option>
				<option value="succeeded">成功</option>
				<option value="failed">失败</option>
				<option value="cancelled">已取消</option>
			</select>
			<Button type="submit" size="sm" variant="secondary">查询</Button>
		</form>
		<Button size="sm" variant="ghost" onclick={() => load()} disabled={loading}>
			<RefreshCw class="size-4 {loading ? 'animate-spin' : ''}" />
		</Button>
	</div>

	{#if feedback}
		<div class="rounded-md border bg-muted/50 px-3 py-2 text-sm">{feedback}</div>
	{/if}
	{#if error}
		<div class="rounded-md border border-destructive px-3 py-2 text-sm text-destructive">{error}</div>
	{/if}

	<!-- 移动端卡片列表 -->
	<div class="space-y-2.5 md:hidden">
		{#if loading && items.length === 0}
			<Card.Root><Card.Content class="py-8 text-center text-sm text-muted-foreground">加载中...</Card.Content></Card.Root>
		{:else if items.length === 0}
			<Card.Root><Card.Content class="py-8 text-center text-sm text-muted-foreground">暂无任务记录</Card.Content></Card.Root>
		{:else}
			{#each items as job (job.id)}
				<Card.Root>
					<Card.Content class="space-y-2 p-3.5">
						<div class="flex items-center justify-between gap-2">
							<div class="flex items-center gap-2">
								<span class="font-mono text-xs text-muted-foreground">#{job.id}</span>
								<span class="text-sm font-medium">{job.kind}</span>
							</div>
							<Badge variant={statusVariant(job.state)} class="text-[10px]">{job.state}</Badge>
						</div>
						<div class="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
							<span>Set: {job.set_id ?? '-'} · 重试 {job.attempts}</span>
							<span>{formatDateTime(job.created_at)}</span>
						</div>
						<div class="flex justify-end gap-1.5 pt-1">
							<Button size="sm" variant="outline" onclick={() => openDetail(job.id)} class="h-7 gap-1 px-2 text-xs">
								<Eye class="size-3.5" />
								详情
							</Button>
							{#if job.state === 'queued' || job.state === 'running'}
								<Button size="sm" variant="destructive" onclick={() => cancelJob(job.id)} class="h-7 px-2 text-xs">
									取消
								</Button>
							{/if}
							{#if job.state === 'failed' || job.state === 'cancelled'}
								<Button size="sm" variant="secondary" onclick={() => retryJob(job.id)} class="h-7 px-2 text-xs">
									重试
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
							<Table.Cell colspan={7} class="py-8 text-center text-sm text-muted-foreground">
								加载中...
							</Table.Cell>
						</Table.Row>
					{:else if items.length === 0}
						<Table.Row>
							<Table.Cell colspan={7} class="py-8 text-center text-sm text-muted-foreground">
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
								<Table.Cell class="font-mono text-xs">{job.set_id ?? '-'}</Table.Cell>
								<Table.Cell class="font-mono text-xs">{job.attempts}</Table.Cell>
								<Table.Cell class="text-xs text-muted-foreground">{formatDateTime(job.created_at)}</Table.Cell>
								<Table.Cell class="text-right">
									<div class="flex justify-end gap-1">
										<Button size="sm" variant="ghost" onclick={() => openDetail(job.id)} title="详情">
											<Eye class="size-3.5" />
										</Button>
										{#if job.state === 'queued' || job.state === 'running'}
											<Button size="sm" variant="ghost" onclick={() => cancelJob(job.id)} title="取消">
												<XCircle class="size-3.5 text-destructive" />
											</Button>
										{/if}
										{#if job.state === 'failed' || job.state === 'cancelled'}
											<Button size="sm" variant="ghost" onclick={() => retryJob(job.id)} title="重试">
												<RotateCcw class="size-3.5" />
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
			<Button variant="outline" size="sm" disabled={loading} onclick={() => load(nextCursor ?? undefined)}>
				加载更多
			</Button>
		</div>
	{/if}
</div>

<Dialog.Root bind:open={detailOpen}>
	<Dialog.Content class="max-h-[85vh] overflow-y-auto sm:max-w-2xl">
		<Dialog.Header>
			<Dialog.Title>任务详情 {detail ? `#${detail.job.id}` : ''}</Dialog.Title>
		</Dialog.Header>
		{#if detailLoading}
			<div class="py-6 text-center text-sm text-muted-foreground">加载中...</div>
		{:else if detail}
			<div class="space-y-4 text-xs">
				<div class="grid grid-cols-2 gap-2">
					<div class="rounded-md border p-2">
						<div class="text-muted-foreground">类型 / 状态</div>
						<div class="mt-0.5 font-medium">{detail.job.kind} · {detail.job.state}</div>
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
					<div class="rounded-md border border-destructive p-2.5 text-destructive">
						<div class="font-medium">错误摘要</div>
						<pre class="mt-1 whitespace-pre-wrap font-mono">{detail.job.error_summary}</pre>
					</div>
				{/if}

				{#if detail.managed_files.length > 0}
					<div class="space-y-1.5">
						<div class="font-medium text-muted-foreground">关联托管文件 ({detail.managed_files.length})</div>
						<div class="space-y-1">
							{#each detail.managed_files as mf (mf.id)}
								<div class="flex items-center justify-between gap-2 rounded-md border px-2.5 py-1.5">
									<span class="truncate font-mono">{mf.rel_path}</span>
									<span class="shrink-0 text-muted-foreground">{mf.status} · {formatBytes(mf.size)}</span>
								</div>
							{/each}
						</div>
					</div>
				{/if}
			</div>
		{/if}
	</Dialog.Content>
</Dialog.Root>
