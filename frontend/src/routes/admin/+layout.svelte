<script lang="ts">
  import { page } from "$app/state";
  import { ModeWatcher, toggleMode, mode } from "mode-watcher";
  import { auth } from "#lib/stores/auth.svelte";
  import { api, formatApiError } from "#lib/api/client";
  import { Button } from "#lib/components/ui/button";
  import { Input } from "#lib/components/ui/input";
  import { Label } from "#lib/components/ui/label";
  import * as Card from "#lib/components/ui/card";
  import * as Sheet from "#lib/components/ui/sheet";
  import {
    LayoutDashboard,
    Disc3,
    Music,
    FolderOpen,
    ListTodo,
    Users,
    HardDrive,
    ScrollText,
    Sun,
    Moon,
    Menu,
    LogOut,
    ExternalLink,
    KeyRound,
  } from "@lucide/svelte";

  auth.init();

  let { children } = $props();

  let mobileOpen = $state(false);
  let tokenInput = $state("");
  let loginLoading = $state(false);
  let loginError = $state("");

  const navItems = [
    { href: "/admin", label: "总览", icon: LayoutDashboard },
    { href: "/admin/beatmapsets", label: "谱面集", icon: Disc3 },
    { href: "/admin/beatmaps", label: "谱面索引", icon: Music },
    { href: "/admin/files", label: "文件索引", icon: FolderOpen },
    { href: "/admin/jobs", label: "任务队列", icon: ListTodo },
    { href: "/admin/accounts", label: "下载账号", icon: Users },
    { href: "/admin/storage", label: "存储与清理", icon: HardDrive },
    { href: "/admin/logs", label: "日志与审计", icon: ScrollText },
  ];

  function isActive(href: string): boolean {
    const pathname = page.url.pathname;
    if (href === "/admin")
      return pathname === "/admin" || pathname === "/admin/";
    return pathname === href || pathname.startsWith(href + "/");
  }

  const currentTitle = $derived.by(() => {
    const found = navItems.find((item) => isActive(item.href));
    return found ? found.label : "管理后台";
  });

  async function handleLogin(e: SubmitEvent) {
    e.preventDefault();
    const trimmed = tokenInput.trim();
    if (!trimmed) {
      loginError = "请输入管理员令牌";
      return;
    }
    loginLoading = true;
    loginError = "";
    auth.setToken(trimmed);
    const { error, response } = await api.GET("/api/admin/dashboard");
    loginLoading = false;
    if (error || !response.ok) {
      auth.logout();
      loginError =
        response.status === 401
          ? "令牌无效或已过期, 请检查后重试"
          : formatApiError(error, "验证失败");
      return;
    }
    tokenInput = "";
  }
</script>

<svelte:head>
  <title>{currentTitle} · OsuBeatmapDownloader</title>
  <meta name="robots" content="noindex, nofollow" />
</svelte:head>

<ModeWatcher />

{#if !auth.isAuthenticated}
  <div class="flex min-h-screen items-center justify-center bg-background p-4">
    <Card.Root class="w-full max-w-sm">
      <Card.Header class="space-y-1">
        <div class="flex items-center justify-between">
          <Card.Title class="text-xl font-semibold tracking-tight"
            >管理后台</Card.Title
          >
          <Button
            variant="ghost"
            size="icon"
            onclick={toggleMode}
            title="切换深浅色模式"
          >
            {#if mode.current === "dark"}
              <Sun class="size-4" />
            {:else}
              <Moon class="size-4" />
            {/if}
          </Button>
        </div>
        <Card.Description>输入配置中的 web.admin_token 以登录</Card.Description>
      </Card.Header>
      <Card.Content>
        <form onsubmit={handleLogin} class="space-y-4">
          <div class="space-y-2">
            <Label for="admin-token">管理员令牌 (Bearer Token)</Label>
            <div class="relative">
              <KeyRound
                class="pointer-events-none absolute top-2.5 left-3 size-4 text-muted-foreground"
              />
              <Input
                id="admin-token"
                type="password"
                placeholder="请输入 admin_token"
                class="pl-9"
                bind:value={tokenInput}
                disabled={loginLoading}
                autocomplete="current-password"
              />
            </div>
          </div>
          {#if loginError}
            <p class="text-sm text-destructive">{loginError}</p>
          {/if}
          <Button type="submit" class="w-full" disabled={loginLoading}>
            {loginLoading ? "验证中..." : "登录"}
          </Button>
        </form>
      </Card.Content>
    </Card.Root>
  </div>
{:else}
  <div class="flex min-h-screen bg-background">
    <aside class="hidden w-56 shrink-0 border-r bg-card lg:flex lg:flex-col">
      <div class="flex h-14 items-center border-b px-4">
        <a
          href="/admin"
          class="flex items-center gap-2 font-semibold tracking-tight"
        >
          <Disc3 class="size-5" />
          <span class="truncate text-sm">OsuMirror Admin</span>
        </a>
      </div>
      <nav class="flex-1 space-y-1 p-3">
        {#each navItems as item (item.href)}
          {@const Icon = item.icon}
          <a
            href={item.href}
            class="flex items-center gap-2.5 rounded-md px-3 py-2 text-sm font-medium transition-colors {isActive(
              item.href,
            )
              ? 'bg-primary text-primary-foreground'
              : 'text-muted-foreground hover:bg-accent hover:text-accent-foreground'}"
          >
            <Icon class="size-4 shrink-0" />
            <span>{item.label}</span>
          </a>
        {/each}
      </nav>
      <div class="border-t p-3 text-xs text-muted-foreground">
        <a
          href="/docs"
          target="_blank"
          rel="noreferrer"
          class="flex items-center justify-between rounded-md px-2 py-1.5 hover:bg-accent hover:text-accent-foreground"
        >
          <span>API 文档</span>
          <ExternalLink class="size-3.5" />
        </a>
      </div>
    </aside>

    <div class="flex min-w-0 flex-1 flex-col">
      <header
        class="sticky top-0 z-20 flex h-14 items-center justify-between border-b bg-background/95 px-4 backdrop-blur lg:px-6"
      >
        <div class="flex items-center gap-2">
          <Sheet.Root bind:open={mobileOpen}>
            <Sheet.Trigger>
              {#snippet child({ props })}
                <Button
                  {...props}
                  variant="ghost"
                  size="icon"
                  class="lg:hidden"
                  title="打开菜单"
                >
                  <Menu class="size-5" />
                </Button>
              {/snippet}
            </Sheet.Trigger>
            <Sheet.Content side="left" class="w-64 p-0">
              <div class="flex h-14 items-center border-b px-4">
                <div
                  class="flex items-center gap-2 font-semibold tracking-tight"
                >
                  <Disc3 class="size-5" />
                  <span class="text-sm">OsuMirror Admin</span>
                </div>
              </div>
              <nav class="space-y-1 p-3">
                {#each navItems as item (item.href)}
                  {@const Icon = item.icon}
                  <a
                    href={item.href}
                    onclick={() => (mobileOpen = false)}
                    class="flex items-center gap-2.5 rounded-md px-3 py-2 text-sm font-medium transition-colors {isActive(
                      item.href,
                    )
                      ? 'bg-primary text-primary-foreground'
                      : 'text-muted-foreground hover:bg-accent hover:text-accent-foreground'}"
                  >
                    <Icon class="size-4 shrink-0" />
                    <span>{item.label}</span>
                  </a>
                {/each}
              </nav>
              <div class="border-t p-3 text-xs text-muted-foreground">
                <a
                  href="/docs"
                  target="_blank"
                  rel="noreferrer"
                  class="flex items-center justify-between rounded-md px-2 py-1.5 hover:bg-accent hover:text-accent-foreground"
                >
                  <span>API 文档</span>
                  <ExternalLink class="size-3.5" />
                </a>
              </div>
            </Sheet.Content>
          </Sheet.Root>
          <h1 class="text-base font-semibold tracking-tight">{currentTitle}</h1>
        </div>

        <div class="flex items-center gap-1.5">
          <Button
            variant="ghost"
            size="icon"
            onclick={toggleMode}
            title="切换深浅色模式"
          >
            {#if mode.current === "dark"}
              <Sun class="size-4" />
            {:else}
              <Moon class="size-4" />
            {/if}
          </Button>
          <Button
            variant="ghost"
            size="sm"
            onclick={() => auth.logout()}
            class="gap-1.5"
          >
            <LogOut class="size-4" />
            <span class="hidden sm:inline">退出</span>
          </Button>
        </div>
      </header>

      <main class="flex-1 p-4 lg:p-6">
        <div class="mx-auto w-full max-w-7xl">
          {@render children()}
        </div>
      </main>
    </div>
  </div>
{/if}
