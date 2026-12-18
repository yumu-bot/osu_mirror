<script lang="ts">
	import {
		api,
		beatmapBackgroundUrl,
		beatmapVideoUrl,
		beatmapAudioUrl,
		beatmapOsuUrl,
		beatmapFileUrl
	} from '#lib/api/client';
	import type { components } from '#lib/api/schema.d.ts';
	import { formatBytes, statusVariant } from '#lib/format';
	import { globalAudio } from '#lib/stores/globalAudio.svelte';
	import * as Dialog from '#lib/components/ui/dialog';
	import * as Tabs from '#lib/components/ui/tabs';
	import { Button } from '#lib/components/ui/button';
	import { Badge } from '#lib/components/ui/badge';
	import {
		Download,
		Image,
		Video,
		Music,
		FileText,
		FolderOpen,
		Play,
		Pause,
		Volume2,
		VolumeX
	} from '@lucide/svelte';

	type BeatmapListView = components['schemas']['BeatmapListView'];
	type FileListView = components['schemas']['FileListView'];

	let {
		open = $bindable(false),
		beatmap = null,
		initialFiles = null
	}: {
		open: boolean;
		beatmap: BeatmapListView | null;
		initialFiles?: FileListView[] | null;
	} = $props();

	let activeTab = $state('background');
	let osuText = $state('');
	let osuLoading = $state(false);
	let osuError = $state('');
	let files = $state<FileListView[]>([]);
	let filesLoading = $state(false);
	let selectedFilePath = $state('');
	let videoEl = $state<HTMLVideoElement | null>(null);
	let isProgrammaticVideoSeek = false;

	const selectedFile = $derived(files.find((f) => f.path === selectedFilePath) ?? files[0] ?? null);
	const beatmapAudioSrc = $derived(
		beatmap?.audio_path ? beatmapAudioUrl(beatmap.beatmap_id) : null
	);

	function isImagePath(path: string): boolean {
		return /\.(png|jpe?g|webp|gif|bmp)$/i.test(path);
	}

	function isAudioPath(path: string): boolean {
		return /\.(mp3|ogg|wav|flac|m4a)$/i.test(path);
	}

	function formatTime(sec: number): string {
		if (!Number.isFinite(sec) || sec < 0) return '0:00';
		const m = Math.floor(sec / 60);
		const s = Math.floor(sec % 60);
		return `${m}:${s.toString().padStart(2, '0')}`;
	}

	function beatmapAudioMeta() {
		if (!beatmap) return { title: '音频预览' };
		return {
			title: beatmap.set_title || beatmap.difficulty,
			subtitle: `${beatmap.difficulty} · ${beatmap.audio_path ?? ''}`
		};
	}

	// 视频与全局音轨同步逻辑
	function handleVideoPlay() {
		if (!videoEl || !beatmapAudioSrc) return;
		globalAudio.setPlaybackRate(videoEl.playbackRate || 1);
		void globalAudio.play(beatmapAudioSrc, beatmapAudioMeta(), videoEl.currentTime);
	}

	function handleVideoPause() {
		// 仅在弹窗打开且停留在视频 tab 时响应用户主动暂停，避免关闭弹窗或切 tab 时中断全局音频
		if (!open || activeTab !== 'video') return;
		if (beatmapAudioSrc && globalAudio.isCurrent(beatmapAudioSrc)) {
			globalAudio.pause();
		}
	}

	function handleVideoSeeked() {
		if (isProgrammaticVideoSeek) {
			isProgrammaticVideoSeek = false;
			return;
		}
		if (!videoEl || !beatmapAudioSrc) return;
		if (globalAudio.isCurrent(beatmapAudioSrc)) {
			globalAudio.seek(videoEl.currentTime);
		}
	}

	function handleVideoRateChange() {
		if (!videoEl || !beatmapAudioSrc) return;
		if (globalAudio.isCurrent(beatmapAudioSrc)) {
			globalAudio.setPlaybackRate(videoEl.playbackRate || 1);
		}
	}

	function handleVideoTimeUpdate() {
		if (!videoEl || !beatmapAudioSrc) return;
		if (
			!globalAudio.isCurrent(beatmapAudioSrc) ||
			!globalAudio.playing ||
			videoEl.seeking ||
			isProgrammaticVideoSeek
		) {
			return;
		}
		const audioTime = globalAudio.getLiveCurrentTime();
		const drift = Math.abs(videoEl.currentTime - audioTime);
		if (drift > 0.4) {
			isProgrammaticVideoSeek = true;
			videoEl.currentTime = audioTime;
		}
	}

	function handleVideoLoadedMetadata() {
		if (!videoEl || !beatmapAudioSrc) return;
		const audioTime = globalAudio.getLiveCurrentTime();
		if (globalAudio.isCurrent(beatmapAudioSrc) && audioTime > 0) {
			isProgrammaticVideoSeek = true;
			videoEl.currentTime = audioTime;
		}
	}

	$effect(() => {
		if (!open || !beatmap) return;

		// 默认选中有内容的 tab
		if (beatmap.background_path) {
			activeTab = 'background';
		} else if (beatmap.video_path) {
			activeTab = 'video';
		} else if (beatmap.audio_path) {
			activeTab = 'audio';
		} else {
			activeTab = 'osu';
		}

		// 加载 .osu 文本
		osuText = '';
		osuError = '';
		osuLoading = true;
		const bmId = beatmap.beatmap_id;
		fetch(beatmapOsuUrl(bmId))
			.then(async (res) => {
				if (!res.ok) throw new Error(`HTTP ${res.status}`);
				osuText = await res.text();
			})
			.catch((e) => {
				osuError = e instanceof Error ? e.message : '加载 .osu 失败';
			})
			.finally(() => {
				osuLoading = false;
			});

		// 加载谱面集内所有文件
		if (initialFiles && initialFiles.length > 0) {
			files = initialFiles;
			selectedFilePath = initialFiles[0]?.path ?? '';
			filesLoading = false;
		} else {
			const setKey = beatmap.official_set_id ?? beatmap.set_id;
			files = [];
			selectedFilePath = '';
			filesLoading = true;
			api
				.GET('/api/admin/beatmapsets/{id}/files', {
					params: { path: { id: setKey }, query: { page: 1, page_size: 500 } }
				})
				.then(({ data }) => {
					files = data?.items ?? [];
					selectedFilePath = files[0]?.path ?? '';
				})
				.finally(() => {
					filesLoading = false;
				});
		}
	});
</script>

<Dialog.Root bind:open>
	<Dialog.Content
		class="flex max-h-[90vh] w-[calc(100vw-2rem)] flex-col gap-4 overflow-hidden p-4 sm:max-w-[min(92vw,60rem)] sm:p-6"
	>
		{#if beatmap}
			<Dialog.Header class="shrink-0 text-left">
				<Dialog.Title class="pr-6 text-base font-semibold sm:text-lg">
					{beatmap.difficulty}
					<span class="ml-1.5 font-mono text-xs font-normal text-muted-foreground">#{beatmap.beatmap_id}</span>
				</Dialog.Title>
				<Dialog.Description class="truncate text-xs">
					谱面集 #{beatmap.official_set_id ?? beatmap.set_id} {beatmap.set_title || ''}
				</Dialog.Description>
			</Dialog.Header>

			<Tabs.Root bind:value={activeTab} class="flex min-h-0 flex-1 flex-col">
				<Tabs.List class="grid w-full shrink-0 {beatmap.video_path ? 'grid-cols-5' : 'grid-cols-4'}">
					<Tabs.Trigger value="background" class="gap-1.5 whitespace-nowrap text-xs sm:text-sm">
						<Image class="hidden size-3.5 sm:inline" />
						背景图
					</Tabs.Trigger>
					{#if beatmap.video_path}
						<Tabs.Trigger value="video" class="gap-1.5 whitespace-nowrap text-xs sm:text-sm">
							<Video class="hidden size-3.5 sm:inline" />
							背景视频
						</Tabs.Trigger>
					{/if}
					<Tabs.Trigger value="audio" class="gap-1.5 whitespace-nowrap text-xs sm:text-sm">
						<Music class="hidden size-3.5 sm:inline" />
						音频
					</Tabs.Trigger>
					<Tabs.Trigger value="osu" class="gap-1.5 whitespace-nowrap text-xs sm:text-sm">
						<FileText class="hidden size-3.5 sm:inline" />
						.osu
					</Tabs.Trigger>
					<Tabs.Trigger value="files" class="gap-1.5 whitespace-nowrap text-xs sm:text-sm">
						<FolderOpen class="hidden size-3.5 sm:inline" />
						其他文件
					</Tabs.Trigger>
				</Tabs.List>

				<!-- 背景图 -->
				<Tabs.Content value="background" class="mt-4 min-h-0 flex-1 overflow-y-auto">
					{#if beatmap.background_path}
						<div class="space-y-3">
							<div class="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
								<span class="truncate font-mono">{beatmap.background_path}</span>
								<Button
									size="sm"
									variant="outline"
									href={beatmapBackgroundUrl(beatmap.beatmap_id)}
									target="_blank"
									rel="noreferrer"
									class="h-7 gap-1 px-2.5 text-xs"
								>
									<Download class="size-3" />
									下载原图
								</Button>
							</div>
							<div class="flex items-center justify-center overflow-hidden rounded-md border bg-muted/30">
								<img
									src={beatmapBackgroundUrl(beatmap.beatmap_id)}
									alt={beatmap.difficulty}
									class="max-h-[60vh] w-full object-contain"
								/>
							</div>
						</div>
					{:else}
						<div class="flex h-48 items-center justify-center rounded-md border text-sm text-muted-foreground">
							该谱面无背景图
						</div>
					{/if}
				</Tabs.Content>

				{#if beatmap.video_path}
					<!-- 背景视频（自动同步拉取谱面音轨） -->
					<Tabs.Content value="video" class="mt-4 min-h-0 flex-1 overflow-y-auto">
						<div class="space-y-3">
							<div class="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
								<div class="flex min-w-0 flex-wrap items-center gap-2">
									<span class="truncate font-mono">{beatmap.video_path}</span>
									{#if beatmap.audio_path}
										<Badge variant="secondary" class="text-[10px]">
											已同步音轨: {beatmap.audio_path}
										</Badge>
									{/if}
								</div>
								<Button
									size="sm"
									variant="outline"
									href={beatmapVideoUrl(beatmap.beatmap_id)}
									target="_blank"
									rel="noreferrer"
									class="h-7 gap-1 px-2.5 text-xs"
								>
									<Download class="size-3" />
									下载视频
								</Button>
							</div>
							<div class="flex items-center justify-center overflow-hidden rounded-md border bg-black">
								<!-- svelte-ignore a11y_media_has_caption -->
								<video
									bind:this={videoEl}
									controls
									muted={Boolean(beatmapAudioSrc)}
									src={beatmapVideoUrl(beatmap.beatmap_id)}
									onloadedmetadata={handleVideoLoadedMetadata}
									onplay={handleVideoPlay}
									onpause={handleVideoPause}
									onseeked={handleVideoSeeked}
									onratechange={handleVideoRateChange}
									ontimeupdate={handleVideoTimeUpdate}
									class="max-h-[58vh] w-full object-contain"
								></video>
							</div>
						</div>
					</Tabs.Content>
				{/if}

				<!-- 音频（由全局播放器驱动，关闭弹窗不断流） -->
				<Tabs.Content value="audio" class="mt-4 min-h-0 flex-1 overflow-y-auto">
					{#if beatmapAudioSrc && beatmap.audio_path}
						{@const isCurrentAudio = globalAudio.isCurrent(beatmapAudioSrc)}
						{@const isPlayingCurrent = isCurrentAudio && globalAudio.playing}
						<div class="space-y-4 rounded-md border bg-muted/20 p-4 sm:p-6">
							<div class="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
								<span class="truncate font-mono">{beatmap.audio_path}</span>
								<Button
									size="sm"
									variant="outline"
									href={beatmapAudioSrc}
									target="_blank"
									rel="noreferrer"
									class="h-7 gap-1 px-2.5 text-xs"
								>
									<Download class="size-3" />
									下载音频
								</Button>
							</div>

							<div class="flex flex-col gap-3 rounded-lg border bg-background p-3 sm:p-4">
								<div class="flex items-center gap-3">
									<Button
										size="sm"
										variant="default"
										onclick={() => globalAudio.toggle(beatmapAudioSrc, beatmapAudioMeta())}
										class="gap-1.5"
									>
										{#if isPlayingCurrent}
											<Pause class="size-4" />
											暂停
										{:else}
											<Play class="size-4" />
											播放
										{/if}
									</Button>
									<span class="w-11 font-mono text-xs text-muted-foreground">
										{formatTime(isCurrentAudio ? globalAudio.currentTime : 0)}
									</span>
									<input
										type="range"
										min={0}
										max={Math.max(0.1, isCurrentAudio ? globalAudio.duration : 1)}
										step={0.1}
										disabled={!isCurrentAudio}
										value={isCurrentAudio ? globalAudio.currentTime : 0}
										oninput={(e) =>
											globalAudio.seek(Number((e.currentTarget as HTMLInputElement).value))}
										class="h-1.5 flex-1 cursor-pointer accent-primary disabled:opacity-50"
									/>
									<span class="w-11 text-right font-mono text-xs text-muted-foreground">
										{formatTime(isCurrentAudio ? globalAudio.duration : 0)}
									</span>
								</div>

								<div class="flex items-center justify-between gap-2 text-xs text-muted-foreground">
									<span>使用全局播放器播放，关闭弹窗后可在右下角继续控制</span>
									<div class="flex items-center gap-1.5">
										<Button
											variant="ghost"
											size="icon-sm"
											onclick={() => globalAudio.setMuted(!globalAudio.muted)}
											class="size-6"
										>
											{#if globalAudio.muted || globalAudio.volume === 0}
												<VolumeX class="size-3.5" />
											{:else}
												<Volume2 class="size-3.5" />
											{/if}
										</Button>
										<input
											type="range"
											min={0}
											max={1}
											step={0.01}
											value={globalAudio.muted ? 0 : globalAudio.volume}
											oninput={(e) =>
												globalAudio.setVolume(Number((e.currentTarget as HTMLInputElement).value))}
											class="h-1 w-24 cursor-pointer accent-primary"
										/>
									</div>
								</div>
							</div>
						</div>
					{:else}
						<div class="flex h-48 items-center justify-center rounded-md border text-sm text-muted-foreground">
							该谱面无音频文件
						</div>
					{/if}
				</Tabs.Content>

				<!-- .osu 文本 -->
				<Tabs.Content value="osu" class="mt-4 flex min-h-0 flex-1 flex-col space-y-2 overflow-hidden">
					<div class="flex items-center justify-between text-xs text-muted-foreground">
						<span>大小: {formatBytes(beatmap.osu_size)}</span>
						<Button
							size="sm"
							variant="outline"
							href={beatmapOsuUrl(beatmap.beatmap_id)}
							target="_blank"
							rel="noreferrer"
							class="h-7 gap-1 px-2.5 text-xs"
						>
							<Download class="size-3" />
							下载 .osu
						</Button>
					</div>
					{#if osuLoading}
						<div class="flex h-48 items-center justify-center rounded-md border text-sm text-muted-foreground">
							加载中...
						</div>
					{:else if osuError}
						<div class="rounded-md border border-destructive p-4 text-sm text-destructive">{osuError}</div>
					{:else}
						<pre class="max-h-[58vh] flex-1 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed">{osuText}</pre>
					{/if}
				</Tabs.Content>

				<!-- 其他文件（下拉框选择 .osz 内所有文件） -->
				<Tabs.Content value="files" class="mt-4 min-h-0 flex-1 space-y-4 overflow-y-auto">
					{#if filesLoading}
						<div class="flex h-40 items-center justify-center rounded-md border text-sm text-muted-foreground">
							加载文件列表中...
						</div>
					{:else if files.length === 0}
						<div class="flex h-40 items-center justify-center rounded-md border text-sm text-muted-foreground">
							暂无可选文件
						</div>
					{:else}
						<div class="flex flex-col gap-2 sm:flex-row sm:items-center">
							<select
								class="h-9 min-w-0 flex-1 rounded-md border bg-background px-3 font-mono text-xs sm:text-sm"
								bind:value={selectedFilePath}
							>
								{#each files as f (f.id)}
									<option value={f.path}>
										{f.path} ({f.role} · {formatBytes(f.size)})
									</option>
								{/each}
							</select>
							{#if selectedFile}
								<Button
									size="sm"
									variant="default"
									href={beatmapFileUrl(beatmap.beatmap_id, selectedFile.path)}
									target="_blank"
									rel="noreferrer"
									class="shrink-0 gap-1.5"
								>
									<Download class="size-3.5" />
									下载文件
								</Button>
							{/if}
						</div>

						{#if selectedFile}
							<div class="space-y-3 rounded-md border p-3 sm:p-4">
								<div class="flex flex-wrap items-center justify-between gap-2 text-xs">
									<span class="break-all font-mono font-medium">{selectedFile.path}</span>
									<div class="flex items-center gap-1.5">
										<Badge variant="outline">{selectedFile.role}</Badge>
										<Badge variant={statusVariant(selectedFile.blob_status)}>{selectedFile.blob_status}</Badge>
										<span class="font-mono text-muted-foreground">{formatBytes(selectedFile.size)}</span>
									</div>
								</div>

								{#if isImagePath(selectedFile.path)}
									<div class="flex items-center justify-center overflow-hidden rounded-md border bg-muted/30">
										<img
											src={beatmapFileUrl(beatmap.beatmap_id, selectedFile.path)}
											alt={selectedFile.path}
											class="max-h-[48vh] w-full object-contain"
										/>
									</div>
								{:else if isAudioPath(selectedFile.path)}
									{@const fileAudioSrc = beatmapFileUrl(beatmap.beatmap_id, selectedFile.path)}
									{@const isCurrentFileAudio = globalAudio.isCurrent(fileAudioSrc)}
									<div class="flex items-center gap-3 rounded-md border bg-muted/20 p-3">
										<Button
											size="sm"
											variant="default"
											onclick={() =>
												globalAudio.toggle(fileAudioSrc, {
													title: selectedFile.path,
													subtitle: beatmap.set_title || beatmap.difficulty
												})}
											class="gap-1.5"
										>
											{#if isCurrentFileAudio && globalAudio.playing}
												<Pause class="size-3.5" />
												暂停
											{:else}
												<Play class="size-3.5" />
												播放
											{/if}
										</Button>
										<span class="w-11 font-mono text-xs text-muted-foreground">
											{formatTime(isCurrentFileAudio ? globalAudio.currentTime : 0)}
										</span>
										<input
											type="range"
											min={0}
											max={Math.max(0.1, isCurrentFileAudio ? globalAudio.duration : 1)}
											step={0.1}
											disabled={!isCurrentFileAudio}
											value={isCurrentFileAudio ? globalAudio.currentTime : 0}
											oninput={(e) =>
												globalAudio.seek(Number((e.currentTarget as HTMLInputElement).value))}
											class="h-1.5 flex-1 cursor-pointer accent-primary disabled:opacity-50"
										/>
										<span class="w-11 text-right font-mono text-xs text-muted-foreground">
											{formatTime(isCurrentFileAudio ? globalAudio.duration : 0)}
										</span>
									</div>
								{/if}
							</div>
						{/if}
					{/if}
				</Tabs.Content>
			</Tabs.Root>
		{/if}
	</Dialog.Content>
</Dialog.Root>
