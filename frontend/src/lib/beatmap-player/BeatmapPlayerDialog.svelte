<script lang="ts">
	import * as Dialog from '#lib/components/ui/dialog';
	import BeatmapPlayer, { type BeatmapPlayerProps } from './BeatmapPlayer.svelte';

	export interface BeatmapPlayerDialogProps extends BeatmapPlayerProps {
		/** 控制弹窗开关（支持 bind:open） */
		open?: boolean;
		/** 弹窗标题 */
		title?: string;
		/** 弹窗副标题 / 描述 */
		description?: string;
		/** 弹窗内容区域自定义 class */
		contentClass?: string;
	}

	let {
		open = $bindable(false),
		title = '谱面预览',
		description,
		contentClass = '',
		osuUrl,
		osuFile = null,
		osuBytes = null,
		audioUrl,
		audioFile = null,
		backend = 'auto',
		convert,
		mods,
		showCursor = true,
		showCatcher = true,
		showMods = true,
		showInfo = true,
		keyboardShortcuts = true,
		class: playerClass = ''
	}: BeatmapPlayerDialogProps = $props();
</script>

<Dialog.Root bind:open>
	<Dialog.Content
		class="max-h-[92vh] overflow-y-auto sm:max-w-5xl {contentClass}"
	>
		<Dialog.Header>
			<Dialog.Title>{title}</Dialog.Title>
			{#if description}
				<Dialog.Description>{description}</Dialog.Description>
			{/if}
		</Dialog.Header>

		{#if open}
			<BeatmapPlayer
				{osuUrl}
				{osuFile}
				{osuBytes}
				{audioUrl}
				{audioFile}
				{backend}
				{convert}
				{mods}
				{showCursor}
				{showCatcher}
				{showMods}
				{showInfo}
				{keyboardShortcuts}
				class={playerClass}
			/>
		{/if}
	</Dialog.Content>
</Dialog.Root>
