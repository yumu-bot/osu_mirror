<script lang="ts">
  import * as Dialog from "#lib/components/ui/dialog";
  import { globalAudio } from "#lib/stores/globalAudio.svelte";
  import { X } from "@lucide/svelte";
  import BeatmapPlayer, {
    type BeatmapPlayerProps,
  } from "./BeatmapPlayer.svelte";

  export interface BeatmapPlayerDialogProps extends BeatmapPlayerProps {
    /** 控制弹窗开关（支持 bind:open） */
    open?: boolean;
    bid?: number;
    artist?: string;
    /** 弹窗标题 */
    title?: string;
    /** 弹窗副标题 / 描述 */
    description?: string;
    /** 弹窗内容区域自定义 class */
    contentClass?: string;
  }

  let {
    open = $bindable(false),
    bid,
    artist,
    title = "谱面预览",
    description,
    contentClass = "",
    osuUrl,
    osuFile = null,
    osuBytes = null,
    audioUrl,
    audioFile = null,
    backend = "auto",
    convert,
    mods,
    showCursor = true,
    showCatcher = true,
    showMods = true,
    showInfo = true,
    keyboardShortcuts = true,
    class: playerClass = "",
  }: BeatmapPlayerDialogProps = $props();

  // 打开在线谱面预览时暂停全局播放音轨，避免两个播放器同时出声
  $effect(() => {
    if (open && globalAudio.playing) {
      globalAudio.pause();
    }
  });
</script>

<Dialog.Root bind:open>
  <Dialog.Content
    onOpenAutoFocus={(event) => event.preventDefault()}
    showCloseButton={false}
    overlayClass="bg-black/70 backdrop-blur-sm"
    class="flex max-h-[92vh] w-[calc(100vw-1.5rem)] flex-col gap-4 overflow-y-auto rounded-2xl border border-white/10 bg-[#232229] p-4 text-zinc-100 shadow-2xl shadow-black/60 ring-0 [color-scheme:dark] sm:max-w-5xl sm:p-6 {contentClass}"
  >
    <Dialog.Header
      class="flex flex-row items-start justify-between gap-3 space-y-0 border-b border-white/10 pb-3.5 text-left"
    >
      <div class="min-w-0 space-y-1">
        <Dialog.Title
          class="truncate text-base font-semibold tracking-tight text-zinc-100 sm:text-lg"
        >
          {title}
        </Dialog.Title>
        {#if description}
          <Dialog.Description class="truncate text-xs text-zinc-400">
            {description}
          </Dialog.Description>
        {/if}
      </div>
      <Dialog.Close
        aria-label="关闭弹窗"
        class="inline-flex size-8 shrink-0 cursor-pointer items-center justify-center rounded-xl border border-white/10 bg-[#292830] text-zinc-400 transition-colors hover:border-pink-400/40 hover:bg-white/10 hover:text-zinc-100"
      >
        <X class="size-4" />
      </Dialog.Close>
    </Dialog.Header>

    {#if open}
      <BeatmapPlayer
        {osuUrl}
        {osuFile}
        {osuBytes}
        {audioUrl}
        autoplay
        continueAudio={{ bid, artist, title, subtitle: description }}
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
