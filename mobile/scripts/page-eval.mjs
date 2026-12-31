// Reads one value of the page of the phone app on an Android emulator, over
// the debugging port of the WebView (a debug build turns it on). The caller
// forwards the port first:
//
//   adb forward tcp:<port> localabstract:webview_devtools_remote_<pid>
//   node mobile/scripts/page-eval.mjs <port> '<expression>'
//
// It prints the value as JSON and exits 0, or prints why and exits 1. It
// sends nothing but `Runtime.evaluate` to the page, and only to the local
// port (launch-android.sh; review of PR #635, the Android run).

const [port, expression] = process.argv.slice(2);
if (port === undefined || expression === undefined) {
  console.error("usage: page-eval.mjs <port> <expression>");
  process.exit(2);
}

function fail(why) {
  console.error(`page-eval: ${why}`);
  process.exit(1);
}

const limit = setTimeout(() => fail("no answer in 20 s"), 20_000);

let pages;
try {
  pages = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
} catch (error) {
  fail(`no debugging port: ${error}`);
}
const page = pages.find((one) => one.type === "page" && one.webSocketDebuggerUrl);
if (page === undefined) fail("no page on the debugging port");

const socket = new WebSocket(page.webSocketDebuggerUrl);
socket.addEventListener("error", () => fail("the socket failed"));
socket.addEventListener("open", () => {
  socket.send(
    JSON.stringify({
      id: 1,
      method: "Runtime.evaluate",
      params: { expression, returnByValue: true, awaitPromise: true },
    }),
  );
});
socket.addEventListener("message", (event) => {
  const message = JSON.parse(String(event.data));
  if (message.id !== 1) return;
  clearTimeout(limit);
  socket.close();
  const result = message.result;
  if (result?.exceptionDetails !== undefined) fail(JSON.stringify(result.exceptionDetails));
  console.log(JSON.stringify(result?.result?.value ?? null));
  process.exit(0);
});
