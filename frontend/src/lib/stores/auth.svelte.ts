const STORAGE_KEY = "obd_admin_token";

class AuthStore {
  token = $state<string>("");
  ready = $state<boolean>(false);

  init() {
    if (this.ready || typeof window === "undefined") return;
    this.token = localStorage.getItem(STORAGE_KEY) || "";
    this.ready = true;
  }

  get isAuthenticated(): boolean {
    return this.token.trim().length > 0;
  }

  setToken(newToken: string) {
    const trimmed = newToken.trim();
    this.token = trimmed;
    if (typeof window !== "undefined") {
      if (trimmed) {
        localStorage.setItem(STORAGE_KEY, trimmed);
      } else {
        localStorage.removeItem(STORAGE_KEY);
      }
    }
  }

  logout() {
    this.setToken("");
  }
}

export const auth = new AuthStore();
