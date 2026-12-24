<script lang="ts">
  import "./layout.css";
  import { onMount } from "svelte";
  import GlobalAudioPlayer from "#lib/components/GlobalAudioPlayer.svelte";
  import { globalAudio } from "#lib/stores/globalAudio.svelte";

  let { children } = $props();
  onMount(() => globalAudio.connect());
  $effect(() => globalAudio.broadcast());
</script>

{@render children()}
<GlobalAudioPlayer />
