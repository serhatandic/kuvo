import { html } from "./html.ts";

// Traced from kuvo-web's public/code/icon.png and icon-dark.png. The page's CSP
// blocks even data images, so draw the faces inline and switch the tile in CSS.
const KUVO_LOGO = `<svg role="img" aria-label="Kuvo" width="56" height="56" viewBox="0 0 256 256" fill="#131418">
  <defs>
    <linearGradient id="coral" x2="0" y2="1">
      <stop stop-color="#fd7051"/><stop offset=".6" stop-color="#fd7051"/><stop offset="1" stop-color="#fb5648"/>
    </linearGradient>
  </defs>
  <path fill="#7448fc" d="M27 97C11 79 19 53 40 47C55 43 56 41 66 24C78 5 98 7 111 22C120 33 124 32 136 33C151 34 160 46 157 63L152 146H35Z"/>
  <g fill="white" transform="rotate(-7 101 80)">
    <ellipse cx="89" cy="80" rx="5.6" ry="12.3"/><ellipse cx="113" cy="80" rx="5.4" ry="12.3"/>
  </g>
  <path fill="#feca3e" d="M146 115Q122 85 150 63L195 27Q218 7 235 34Q245 49 256 70V153H164Z"/>
  <g transform="rotate(14 198 91)">
    <ellipse cx="188" cy="91" rx="5.4" ry="11.6"/><ellipse cx="208" cy="91" rx="5.4" ry="11.6"/>
  </g>
  <path fill="#2aa4fd" d="M0 115C24 86 58 86 74 137L0 235Z"/>
  <g transform="rotate(-15 42 141)">
    <ellipse cx="31" cy="142" rx="5.4" ry="10.7"/><ellipse cx="53" cy="139" rx="5.2" ry="10.7"/>
  </g>
  <path fill="#3ce0ce" d="M199 136Q221 95 256 105V230Z"/>
  <g transform="rotate(15 246 151)">
    <ellipse cx="237" cy="150" rx="4.9" ry="10.2"/><ellipse cx="255" cy="153" rx="4.9" ry="10.2"/>
  </g>
  <path fill="url(#coral)" d="M0 242C9 183 84 113 142 113C194 113 242 171 256 222V256H0Z"/>
  <ellipse cx="130" cy="187" rx="8" ry="16.5"/><ellipse cx="162" cy="188" rx="8" ry="16.5"/>
</svg>`;

/** The after-payment page's look: plain and centred, the system's font, light or dark as the system is. */
const PAID_STYLE = [
  ":root{color-scheme:light dark;--icon:#f8f7f6;--bg:#fafafa;--fg:#1c1c1e;--muted:#5f5f66}",
  "@media (prefers-color-scheme:dark){:root{--icon:#1d1f27;--bg:#161618;--fg:#f2f2f4;--muted:#a1a1a8}}",
  "body{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;",
  "padding:24px;box-sizing:border-box;background:var(--bg);color:var(--fg);",
  "font:16px/1.5 system-ui,-apple-system,BlinkMacSystemFont,\"Segoe UI\",Roboto,sans-serif;-webkit-font-smoothing:antialiased}",
  "main{max-width:28rem;text-align:center}",
  "svg{display:block;margin:0 auto 20px;border-radius:22%;background:var(--icon)}",
  "h1{margin:0 0 12px;font-size:24px;font-weight:600;letter-spacing:-0.01em}",
  "p{margin:0;color:var(--muted)}",
].join("");

export function paidPage(): Response {
  return html(
    `<main>${KUVO_LOGO}<h1>Payment received.</h1><p>Your sandbox is getting ready in Kuvo, where it shows under Computers as “Getting ready…”. You can close this tab.</p></main>`,
    200, { title: "Payment received · Kuvo", style: PAID_STYLE, noindex: true },
  );
}
