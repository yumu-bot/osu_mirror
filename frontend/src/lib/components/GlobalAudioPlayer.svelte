<script lang="ts">
	import { globalAudio } from '#lib/stores/globalAudio.svelte';
	import { Button } from '#lib/components/ui/button';
	import { Play, Pause, Volume2, VolumeX, X, Music } from '@lucide/svelte';

	function formatTime(sec: number): string {
		if (!Number.isFinite(sec) || sec < 0) return '0:00';
		const m = Math.floor(sec / 60);
		const s = Math.floor(sec % 60);
		return `${m}:${s.toString().padStart(2, '0')}`;
	}
</script>

{#if globalAudio.visible && globalAudio.src}
	<div
		class="fixed right-4 bottom-4 z-40 w-80 max-w-[calc(100vw-2rem)] rounded-xl border bg-popover/95 p-3 text-popover-foreground shadow-lg backdrop-blur"
	>
		<div class="flex items-start justify-between gap-2">
			<div class="flex min-w-0 items-center gap-2">
				<div class="flex size-8 shrink-0 items-center justify-center rounded-md bg-primary/10 text-primary">
					<Music class="size-4" />
				</div>
				<div class="min-w-0">
					<div class="truncate text-xs font-medium">{globalAudio.title || '音频播放中'}</div>
					{#if globalAudio.subtitle}
						<div class="truncate text-[11px] text-muted-foreground">{globalAudio.subtitle}</div>
					{/if}
				</div>
			</div>
			<Button
				variant="ghost"
				size="icon-sm"
				onclick={() => globalAudio.close()}
				title="关闭播放器"
				class="size-6 shrink-0"
			>
				<X class="size-3.5" />
			</Button>
		</div>

		<div class="mt-2.5 flex items-center gap-2.5">
			<!-- 播放 / 暂停 -->
			<Button
				variant="default"
				size="icon-sm"
				onclick={() => globalAudio.toggle()}
				title={globalAudio.playing ? '暂停' : '播放'}
				class="size-8 shrink-0"
			>
				{#if globalAudio.playing}
					<Pause class="size-3.5" />
				{:else}
					<Play class="size-3.5" />
				{/if}
			</Button>

			<!-- 时间信息在上，时间轴在下 -->
			<div class="flex min-w-0 flex-1 flex-col gap-1">
				<div class="flex items-center justify-between gap-2 text-[11px] leading-none">
					<span class="font-mono text-muted-foreground">
						{formatTime(globalAudio.currentTime)} / {formatTime(globalAudio.duration)}
					</span>
					{#if globalAudio.error}
						<span class="truncate text-destructive">{globalAudio.error}</span>
					{/if}
				</div>
				<input
					type="range"
					min={0}
					max={Math.max(0.1, globalAudio.duration)}
					step={0.1}
					value={globalAudio.currentTime}
					oninput={(e) => globalAudio.seek(Number((e.currentTarget as HTMLInputElement).value))}
					class="h-1.5 w-full cursor-pointer accent-primary"
				/>
			</div>

			<!-- 喇叭图标 + hover 垂直音量滑条 -->
			<div class="group relative shrink-0">
				<div
					class="pointer-events-none absolute bottom-full left-1/2 z-50 -translate-x-1/2 pb-2 opacity-0 transition-opacity duration-150 group-hover:pointer-events-auto group-hover:opacity-100"
				>
					<div
						class="flex flex-col items-center gap-1.5 rounded-lg border bg-popover px-2 py-2.5 shadow-md"
					>
						<span class="font-mono text-[10px] leading-none text-muted-foreground">
							{Math.round((globalAudio.muted ? 0 : globalAudio.volume) * 100)}%
						</span>
						<input
							type="range"
							min={0}
							max={1}
							step={0.01}
							value={globalAudio.muted ? 0 : globalAudio.volume}
							oninput={(e) =>
								globalAudio.setVolume(Number((e.currentTarget as HTMLInputElement).value))}
							aria-label="音量"
							class="h-24 w-1.5 cursor-pointer accent-primary [direction:rtl] [writing-mode:vertical-lr]"
						/>
					</div>
				</div>

				<Button
					variant="ghost"
					size="icon-sm"
					onclick={() => globalAudio.setMuted(!globalAudio.muted)}
					title={globalAudio.muted ? '取消静音' : '静音'}
					class="size-8"
				>
					{#if globalAudio.muted || globalAudio.volume === 0}
						<VolumeX class="size-4" />
					{:else}
						<Volume2 class="size-4" />
					{/if}
				</Button>
			</div>
		</div>
	</div>
{/if}
