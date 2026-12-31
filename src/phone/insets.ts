// Who keeps the page clear of the system bars on the phone (review of PR
// #635, P2-3; docs/design-phone.md, section 14.1). One path on each system:
//
// - Android: the native side. The plugin `mobile/plugins/insets` gives the
//   parent of the webview a padding of the system bars, the display cutout
//   and the keyboard. The page must then add no `env(safe-area-inset-*)`: a
//   System WebView that fills `env()` would give a second space.
// - iOS (and a browser with `pnpm dev:phone`): the CSS, with
//   `env(safe-area-inset-*)` and `viewport-fit=cover`.
//
// The boot of the phone sets the attribute before the first paint, from the
// user agent: the System WebView of Android always names Android. The phone
// CSS reads it (`--phone-inset-*` in `phone.phone.css`).

/** The attribute on the root element: `native` on Android, else `css`. */
export type InsetsOwner = "native" | "css";

/** The owner of the insets for a user agent. */
export function insetsOwner(userAgent: string): InsetsOwner {
  return /\bAndroid\b/.test(userAgent) ? "native" : "css";
}

/** Sets `data-insets` on the root element. */
export function markInsets(root: HTMLElement, userAgent: string): void {
  root.dataset.insets = insetsOwner(userAgent);
}
