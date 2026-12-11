/* OhMyBeni theme for DeepSeek Harness Web UI — browser half.
 * Follows the exact DSH 0.2.2-rc.5 client bundle contract (`window.__ModuleLoader__.load`):
 *   - Overrides `--dsw-*` alias tokens with OhMyBeni's Ceramic Industrial Light & Obsidian Dark palette.
 *   - Live-follows OhMyBeni Dashboard's light/dark toggle via postMessage (`ohmybeni.theme`).
 *   - Live-opens the compact main-page Agent Console's session via postMessage (`ohmybeni.session`).
 *   - Shows an OhMyBeni badge next to DeepSeek Harness in the sidebar.
 */
window.__ModuleLoader__.load({
  id: "@ohmybeni/dsh-theme",
  factory: (require) => {
    const React = require("react");
    const { BrandWordmark } = require("@deepseek-ai/dsh-client-ui-primitives");
    const h = React.createElement;
    const ID = "@ohmybeni/dsh-theme";

    // [token, light, dark] — aligned with apps/dashboard/src/styles.css
    const PALETTE = [
      ["--dsw-alias-bg-base", "#f4f4f0", "#0b0d11"],
      ["--dsw-specific-sidebar-fill", "#ffffff", "#11141b"],
      ["--dsw-alias-bg-layer-1", "#ffffff", "#13161d"],
      ["--dsw-alias-bg-layer-2", "#ffffff", "#1b1f29"],
      ["--dsw-alias-bg-layer-3", "#f8f8f5", "#232835"],
      ["--dsw-alias-bg-module-platform", "#eeeee9", "#1b1f29"],
      ["--dsw-alias-bg-multi-select", "#eeeee9", "#13161d"],
      ["--dsw-alias-bg-overlay", "#e7e7e1", "#232835"],
      ["--dsw-alias-bg-document-preview", "#eeeee9", "#0b0d11"],
      ["--dsw-alias-label-document-preview", "#525866", "#9da5b4"],
      ["--dsw-alias-bg-mask-drop", "#f4f4f0b3", "#0b0d11b3"],
      ["--dsw-alias-bg-skeleton", "#12151a0d", "#f3f5f814"],
      ["--dsw-specific-input-major", "#ffffff", "#13161d"],
      ["--dsw-specific-login-input", "#f4f4f0", "#11141b"],
      ["--dsw-specific-menu", "#fffffff5", "#1b1f29f5"],
      ["--dsw-alias-menu-group-header-fill", "#fffffff0", "#1b1f29f0"],
      ["--dsw-alias-label-primary", "#12151a", "#f3f5f8"],
      ["--dsw-alias-label-secondary", "#525866", "#9da5b4"],
      ["--dsw-alias-label-tertiary", "#666d7c", "#828b9c"],
      ["--dsw-alias-border-l1", "#11141a17", "#ffffff14"],
      ["--dsw-alias-border-l2", "#11141a26", "#ffffff24"],
      ["--dsw-alias-border-l3", "#11141a33", "#ffffff33"],
      ["--dsw-alias-brand-primary", "#df482b", "#f05a3c"],
      ["--dsw-alias-brand-hover", "#c93c20", "#ff6e50"],
      ["--dsw-alias-brand-text", "#c93c20", "#ff7b61"],
      ["--dsw-alias-brand-surface", "#df482b18", "#f05a3c26"],
      ["--dsw-alias-link", "#c93c20", "#ff7b61"],
    ];

    const TOKENS = Object.fromEntries(
      PALETTE.map(([name, light, dark]) => [name, { light, dark }]),
    );

    const MESSAGE = "ohmybeni.theme";
    const REQUEST = "ohmybeni.theme.request";
    const SCHEME_KEY = "ohmybeni.dsh.scheme";
    const THEMES = { light: "ohmybeni-light", dark: "ohmybeni-dark" };
    const SESSION = "ohmybeni.session";
    const SESSION_REQUEST = "ohmybeni.session.request";

    const CSS =
      ".ohmybeni-dsh-brand{display:inline-flex;align-items:center;gap:6px;min-width:0}" +
      ".ohmybeni-dsh-brand-sep{opacity:.32;font-size:11px}" +
      ".ohmybeni-dsh-brand-tag{font-size:11px;font-weight:700;letter-spacing:-.01em;color:var(--dsw-alias-brand-text);white-space:nowrap}";

    function BrandName() {
      return h(
        "span",
        { className: "ohmybeni-dsh-brand" },
        h(BrandWordmark, null),
        h("span", { className: "ohmybeni-dsh-brand-sep", "aria-hidden": true }, "·"),
        h("span", { className: "ohmybeni-dsh-brand-tag" }, "OhMyBeni"),
      );
    }

    function followDashboard(ctx) {
      const theme = ctx.theme;
      const disposers = Object.entries(THEMES).map(([colorScheme, id]) =>
        theme.register({ id, colorScheme, tokens: {} }),
      );
      let wanted = null;
      const enforce = () => {
        if (wanted !== null && theme.getTheme().preference !== wanted) {
          theme.setTheme(wanted);
        }
      };
      const use = (scheme) => {
        wanted = THEMES[scheme];
        enforce();
      };
      try {
        const saved = localStorage.getItem(SCHEME_KEY);
        if (THEMES[saved]) use(saved);
      } catch {
        // ignore storage restrictions
      }
      const onMessage = (event) => {
        if (event.source !== window.parent || event.data?.type !== MESSAGE || !THEMES[event.data.scheme]) {
          return;
        }
        try {
          localStorage.setItem(SCHEME_KEY, event.data.scheme);
        } catch {
          // ignore
        }
        use(event.data.scheme);
      };
      window.addEventListener("message", onMessage);
      const offChange = ctx.on("theme/change", () => queueMicrotask(enforce));
      window.parent.postMessage({ type: REQUEST }, "*");
      return () => {
        window.removeEventListener("message", onMessage);
        offChange();
        for (const d of disposers) d();
      };
    }

    const SETTLE_MS = 5000;
    function followConsoleSession(ctx) {
      let wanted = null;
      let settling = null;
      const shown = (list) =>
        Object.values(list.byId || {}).find((row) => (row?.retainedBy?.mainView ?? 0) > 0)?.id;
      const open = () => {
        const list = ctx.sessions?.list?.getSnapshot?.();
        if (!list || list.phase !== "ready") return;
        if (settling !== null && Date.now() > settling.until) settling = null;
        if (wanted !== null && Array.isArray(list.ids) && list.ids.includes(wanted)) {
          settling = { id: wanted, until: Date.now() + SETTLE_MS };
          wanted = null;
        }
        if (settling !== null && shown(list) !== settling.id) {
          ctx.uiWorkspace?.openSession?.(settling.id);
        }
      };
      const onMessage = (event) => {
        if (event.source !== window.parent || event.data?.type !== SESSION || typeof event.data.sessionId !== "string") {
          return;
        }
        wanted = event.data.sessionId;
        open();
      };
      window.addEventListener("message", onMessage);
      const offList = ctx.sessions?.list?.subscribe?.(open) ?? (() => {});
      window.parent.postMessage({ type: SESSION_REQUEST }, "*");
      return () => {
        window.removeEventListener("message", onMessage);
        offList();
      };
    }

    function apply(ctx) {
      ctx.effect(() => ctx.theme.overrideTokens(ID, TOKENS), "ohmybeni-theme: palette");
      ctx.effect(() => {
        const style = document.createElement("style");
        style.dataset.plugin = ID;
        style.textContent = CSS;
        document.head.appendChild(style);
        return () => style.remove();
      }, "ohmybeni-theme: brand css");

      ctx.slots.inject("sidebar.brand.name", () =>
        ctx.slots.register({ name: "sidebar.brand.name", priority: -1 }, BrandName),
      );

      if (window.parent !== window) {
        ctx.effect(() => followDashboard(ctx), "ohmybeni-theme: follow dashboard scheme");
        ctx.inject(["locale"], (scope) => {
          scope.effect(() => {
            // The managed dashboard and DSH share a hostname but use different ports.
            const parent = document.referrer ? new URL(document.referrer) : null;
            if (!parent || parent.hostname !== location.hostname || parent.protocol !== location.protocol) return;
            const onLanguage = (event) => {
              if (event.source !== window.parent || event.origin !== parent.origin || event.data?.type !== MESSAGE) return;
              const { language } = event.data;
              if ((language === "zh" || language === "en") && scope.locale.getSnapshot().active !== language) {
                scope.locale.setLocale(language);
              }
            };
            window.addEventListener("message", onLanguage);
            window.parent.postMessage({ type: REQUEST }, parent.origin);
            return () => window.removeEventListener("message", onLanguage);
          }, "ohmybeni-theme: follow dashboard language");
        });
        ctx.inject(["sessions", "uiWorkspace"], (scope) => {
          scope.effect(() => followConsoleSession(scope), "ohmybeni-theme: follow console session");
        });
      }
    }

    return {
      inject: ["theme", "slots"],
      apply,
      PALETTE,
      MESSAGE,
      REQUEST,
      SCHEME_KEY,
      THEMES,
      SESSION,
      SESSION_REQUEST,
    };
  },
});
