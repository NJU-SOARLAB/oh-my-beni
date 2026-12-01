// OhMyBeni theme for DeepSeek Harness Web UI — Host half.
// Paints the boot screen in OhMyBeni's Ceramic Light / Obsidian Dark palette and
// pre-applies the scheme last requested by OhMyBeni Dashboard before client plugins mount.

export const name = "ohmybeni-theme";

export const BOOT = {
  light: { bg: "#f4f4f0", brand: "#df482b" },
  dark: { bg: "#0b0d11", brand: "#f05a3c" },
};

export const SCHEME_KEY = "ohmybeni.dsh.scheme";

const schemeCss = ({ bg, brand }) =>
  `background-color:${bg};--dsh-boot-bg:${bg};--dsh-boot-brand:${brand}`;

export const BOOT_STYLE = `body{${schemeCss(BOOT.light)}}body[data-ds-dark-theme]{${schemeCss(BOOT.dark)}}`;

export const BOOT_SCRIPT = `(() => {
  if (window.parent === window) return;
  let scheme = null;
  try { scheme = localStorage.getItem(${JSON.stringify(SCHEME_KEY)}); } catch {}
  if (scheme !== 'light' && scheme !== 'dark') return;
  document.documentElement.style.colorScheme = scheme;
  document.body.toggleAttribute('data-ds-dark-theme', scheme === 'dark');
})()`;

export function apply(ctx) {
  ctx.on("webserver/index-inject", (table) => {
    table.push(
      { kind: "style", text: BOOT_STYLE },
      { kind: "script", placement: "body", text: BOOT_SCRIPT },
    );
  });
}
