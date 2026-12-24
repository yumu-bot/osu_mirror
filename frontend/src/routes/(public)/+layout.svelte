<script lang="ts">
  import { goto, snapshot } from "$app/navigation";
  import { page } from "$app/state";
  import { parseSearch } from "#lib/publicSearch";
  import { globalAudio } from "#lib/stores/globalAudio.svelte";
  import { Search } from "@lucide/svelte";

  let { children } = $props();
  const query = $derived(page.url.searchParams.get("q"));
  const activeSid = $derived(
    page.url.pathname.startsWith("/beatmapsets/") ? page.params.id : undefined,
  );
  const initial = $derived(
    query ??
      (activeSid ? `s:${activeSid}` : (page.url.searchParams.get("bid") ?? "")),
  );
  let input = $derived(initial);
  let invalid = $state(false);
  snapshot({
    capture: () => ({ input, invalid }),
    restore: (saved) => {
      ({ input, invalid } = saved);
    },
  });

  function submit(event: SubmitEvent) {
    event.preventDefault();
    const result = parseSearch(input);
    invalid = result.kind === "invalid";
    if (result.kind === "invalid") return;
    const params = new URLSearchParams();
    if (result.kind === "keyword" && result.q) params.set("q", result.q);
    if (result.kind !== "keyword" && result.bid)
      params.set("bid", String(result.bid));
    const path =
      result.kind === "sid" ? `/beatmapsets/${result.sid}` : "/beatmapsets";
    goto(params.size ? `${path}?${params}` : path);
  }
</script>

<div
  class="site min-h-screen bg-[#19181d] text-zinc-100"
  class:home={page.url.pathname === "/" || page.url.pathname === "/beatmapsets"}
>
  <header class="border-b border-white/10 bg-[#232229]">
    <nav
      class="mx-auto flex max-w-6xl flex-wrap items-center gap-x-8 gap-y-2 px-5 py-4"
    >
      <a href="/" class="flex items-center gap-2 text-lg font-bold"
        ><img src="/logo.svg" alt="" width="28" height="28" />osu! 谱面站</a
      >
      <a
        href="/beatmapsets"
        class="text-sm transition-colors {page.url.pathname.startsWith(
          '/beatmapsets',
        )
          ? 'font-medium text-pink-300'
          : 'text-zinc-200 hover:text-pink-300'}">谱面搜索</a
      >
      <a
        href="/users"
        class="text-sm transition-colors {page.url.pathname.startsWith('/users')
          ? 'font-medium text-pink-300'
          : 'text-zinc-200 hover:text-pink-300'}">用户下载</a
      >
    </nav>
  </header>
  <main
    class="mx-auto max-w-6xl px-5 py-8 sm:py-12 {globalAudio.visible
      ? 'pb-32 sm:pb-28'
      : ''}"
  >
    {#if !page.url.pathname.startsWith("/users")}
      <form onsubmit={submit} class="mx-auto mb-10 max-w-3xl">
        <div class="flex gap-2">
          <input
            aria-label="搜索谱面"
            placeholder="BID, SID, osu! 链接或关键词"
            bind:value={input}
            oninput={() => (invalid = false)}
            class="min-w-0 flex-1 rounded-xl border border-white/15 bg-[#292830] px-4 py-3 outline-pink-400"
          />
          <button class="primary"><Search size={18} />搜索</button>
        </div>
        {#if invalid}<p role="alert" class="mt-3 text-pink-300">
            请输入有效的正整数 ID 或 osu.ppy.sh 谱面链接
          </p>{/if}
      </form>
    {/if}
    {@render children()}
  </main>
</div>

<style>
  .site {
    color-scheme: dark;
    accent-color: #f472b6;
  }
  .home {
    isolation: isolate;
  }
  .home::before,
  .home::after {
    content: "";
    position: fixed;
    inset: 0 auto 0 0;
    width: min(30vw, 28rem);
    z-index: -1;
    pointer-events: none;
    background: url("/beatmap-edge.svg") left center / 100% auto repeat-y;
    mask-image: linear-gradient(
      to right,
      black 12%,
      rgb(0 0 0 / 65%) 44%,
      transparent 95%
    );
  }
  .home::after {
    left: auto;
    right: 0;
    transform: rotate(180deg);
  }
  @media (max-width: 48rem) {
    .home::before,
    .home::after {
      opacity: 0.65;
    }
  }
  .site :global(.primary) {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    gap: 0.4rem;
    background: #f472b6;
    color: #27101e;
    padding: 0.65rem 1rem;
    border-radius: 0.75rem;
    font-weight: 650;
    cursor: pointer;
  }
  .site :global(.primary:hover) {
    background: #f9a8d4;
  }
</style>
