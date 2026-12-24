const OFFICIAL_URL = /^(?:https?:\/\/)?osu\.ppy\.sh(?=\/)/i;
const U32_MAX = 4_294_967_295;

function parseId(value: string): number | null {
  if (!/^\d+$/.test(value)) return null;
  const id = Number(value);
  return Number.isSafeInteger(id) && id > 0 && id <= U32_MAX ? id : null;
}

export function parseSearch(
  input: string,
):
  | { kind: "bid"; bid: number }
  | { kind: "sid"; sid: number; bid?: number }
  | { kind: "keyword"; q: string }
  | { kind: "invalid" } {
  const q = input.trim();
  const invalid = { kind: "invalid" } as const;
  if (/^[bs]:\d+$/i.test(q)) {
    const id = parseId(q.replace(/^[bs]:/i, ""));
    if (id === null) return invalid;
    return q.startsWith("s:") || q.startsWith("S:")
      ? { kind: "sid", sid: id }
      : { kind: "bid", bid: id };
  }

  if (!OFFICIAL_URL.test(q) && !q.startsWith("/")) {
    if (/^(?:[bs]:|[a-z][a-z\d+.-]*:\/\/|[+-]\d+$|\d+\.\d+$)/i.test(q))
      return invalid;
    return { kind: "keyword", q };
  }

  const pathInput = q.replace(OFFICIAL_URL, "");
  const path = pathInput.split(/[?#]/, 1)[0];
  const match = /^\/(beatmaps|beatmapsets|b|s)(?:\/([^/]+))?\/?$/.exec(path);
  if (!match || match[2] === undefined) return invalid;
  const id = parseId(match[2]);
  if (id === null) return invalid;
  if (match[1] === "beatmaps" || match[1] === "b")
    return { kind: "bid", bid: id };
  if (match[1] === "s") return { kind: "sid", sid: id };

  const hash = pathInput.indexOf("#");
  if (hash < 0) return { kind: "sid", sid: id };
  const anchor = /^#(?:osu|taiko|fruits|mania)\/(\d+)$/.exec(
    pathInput.slice(hash),
  );
  if (!anchor) return invalid;
  const bid = parseId(anchor[1]);
  return bid === null ? invalid : { kind: "sid", sid: id, bid };
}
