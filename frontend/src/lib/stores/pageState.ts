const memoryStore = new Map<string, string>();

const STORAGE_PREFIX = "osu_admin_page_state:";

export function loadPageState<T extends Record<string, unknown>>(
  key: string,
  defaults: T,
): T {
  const fullKey = STORAGE_PREFIX + key;
  let raw: string | null = null;
  if (typeof sessionStorage !== "undefined") {
    try {
      raw = sessionStorage.getItem(fullKey);
    } catch {
      raw = memoryStore.get(fullKey) ?? null;
    }
  } else {
    raw = memoryStore.get(fullKey) ?? null;
  }
  if (!raw) return { ...defaults };
  try {
    const parsed = JSON.parse(raw);
    if (parsed && typeof parsed === "object") {
      return { ...defaults, ...parsed };
    }
  } catch {
    // ignore corrupted state
  }
  return { ...defaults };
}

export function savePageState<T extends Record<string, unknown>>(
  key: string,
  state: T,
): void {
  const fullKey = STORAGE_PREFIX + key;
  const serialized = JSON.stringify(state);
  memoryStore.set(fullKey, serialized);
  if (typeof sessionStorage !== "undefined") {
    try {
      sessionStorage.setItem(fullKey, serialized);
    } catch {
      // ignore storage quota errors
    }
  }
}
