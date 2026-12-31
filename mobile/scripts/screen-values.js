// One expression for the page of the phone app: the values that
// android-screen-checks.sh reads over the debugging port of the WebView
// (page-eval.mjs), and that screen-verdict.mjs judges. Lengths are CSS px.
// The headless Chrome check of the review evaluates the same file.
(() => {
  const shown = (element) => {
    if (element === null) return false;
    const rect = element.getBoundingClientRect();
    return (
      rect.width > 0 &&
      rect.height > 0 &&
      rect.bottom > 0 &&
      rect.top < window.innerHeight &&
      getComputedStyle(element).visibility !== "hidden"
    );
  };
  const page = document.querySelector(".phone-slot:not(.phone-slot-under)") ?? document;
  const box = page.querySelector(".room-composer textarea");
  const rect = box === null ? null : box.getBoundingClientRect();
  // Nothing covers the text field: the element at three points of it is the
  // field (the centre, and 8 px inside two corners).
  let covering = null;
  if (rect !== null) {
    const points = [
      [rect.left + rect.width / 2, rect.top + rect.height / 2],
      [rect.left + 8, rect.top + 8],
      [rect.right - 8, rect.bottom - 8],
    ];
    for (const [x, y] of points) {
      const at = document.elementFromPoint(x, y);
      if (at !== box && !box.contains(at)) {
        covering = at === null ? "nothing (out of the screen)" : `${at.tagName}.${at.className}`;
        break;
      }
    }
  }
  const send = [...page.querySelectorAll(".room-composer button")].find(
    (button) => button.textContent.trim() === "Send",
  );
  const sendRect = send === undefined ? null : send.getBoundingClientRect();
  const body = getComputedStyle(document.body);
  const facts = page.querySelector(".room-phone-facts");
  return {
    insets: document.documentElement.dataset.insets ?? null,
    padding: [body.paddingTop, body.paddingRight, body.paddingBottom, body.paddingLeft].join(" "),
    innerHeight: window.innerHeight,
    innerWidth: window.innerWidth,
    visualHeight: window.visualViewport === null ? null : window.visualViewport.height,
    ratio: window.devicePixelRatio,
    focused: box !== null && document.activeElement === box,
    composerTop: rect === null ? null : rect.top,
    composerBottom: rect === null ? null : rect.bottom,
    composerCovered: rect === null ? null : covering,
    sendTop: sendRect === null ? null : sendRect.top,
    sendBottom: sendRect === null ? null : sendRect.bottom,
    factsShown: facts === null ? null : getComputedStyle(facts).display !== "none",
    approvalSignal:
      shown(document.querySelector(".phone-approvals-bar")) ||
      shown(page.querySelector(".room-phone-requests")),
  };
})()
