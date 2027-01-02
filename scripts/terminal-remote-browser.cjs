"use strict";

// Run via native-terminal-remote-smoke.py --browser with local Playwright.
// Only the harness's private invitation and its synthetic PTYs are used.
const { chromium } = require("playwright");
const fs = require("node:fs");
const path = require("node:path");
const assert = require("node:assert/strict");
const [invitationFile, output] = process.argv.slice(2);
const invitation = JSON.parse(fs.readFileSync(invitationFile));
const url = new URL(invitation.url);
assert.equal(url.hostname, process.env.JTERM_TEST_PHONE_HOST || "127.0.0.1");
assert(["127.0.0.1", "203.0.113.1"].includes(url.hostname));
assert.equal(url.protocol, "https:");
const base = url.origin + "/connect";
const root = path.dirname(invitationFile);
function received(host, app) {
  return fs.readFileSync(path.join(root, host, app, "received"));
}

// Use one clock inside Chromium. HTTP responseEnd measures the receipt,
// while the observer measures when the echoed line reaches the DOM.
async function measureEcho(page, host, app, count) {
  const initial = received(host, app);
  const receipts = [], echoes = [];
  let expected = "";
  for (let i = 0; i < count; i++) {
    const value = "jtr-" + String(i).padStart(3, "0") + "-回显";
    expected += value + "\r";
    await page.fill("#text", value);
    await page.evaluate(value => {
      performance.clearResourceTimings();
      const rows = document.querySelector("#rows");
      document.querySelector("#send").addEventListener("click", () => {
        performance.mark("send");
        const observer = new MutationObserver(() => {
          if (!rows.textContent.includes(value)) return;
          performance.mark("echo");
          observer.disconnect();
        });
        observer.observe(rows, {childList:true, subtree:true, characterData:true});
      }, {once:true, capture:true});
    }, value);
    await page.tap("#send:enabled");
    const sample = await page.waitForFunction(() => {
      const [entry] = performance.getEntriesByName(location.origin + "/input", "resource");
      const [echo] = performance.getEntriesByName("echo", "mark");
      if (!entry || !echo) return;
      const [send] = performance.getEntriesByName("send", "mark");
      performance.clearMarks("send");
      performance.clearMarks("echo");
      return [entry.responseEnd - send.startTime, echo.startTime - send.startTime];
    });
    const [receipt, echo] = await sample.jsonValue();
    await sample.dispose();
    assert(receipt >= 0 && echo >= 0);
    receipts.push(receipt);
    echoes.push(echo);
  }
  assert.deepEqual(received(host, app), Buffer.concat([initial, Buffer.from(expected)]));
  function summary(times) {
    times.sort((a, b) => a - b);
    return [0.50, 0.95].map(q => times[Math.ceil(q * times.length) - 1].toFixed(1)).join("/");
  }
  console.log("ok  Chromium", app, "n=" + count, "p50/p95 ms",
    "HTTP receipt", summary(receipts), "DOM echo", summary(echoes), "exact PTY bytes");
}

async function run() {
  const browser = await chromium.launch();
  try {
    const context = await browser.newContext({
      viewport: { width: 393, height: 852 }, deviceScaleFactor: 1, hasTouch: true,
      isMobile: true, locale: "zh-CN", ignoreHTTPSErrors: true,
    });
    const page = await context.newPage();
    const errors = [], external = [];
    page.setDefaultTimeout(16000);
    page.on("pageerror", e => errors.push(e.message));
    page.on("request", r => {
      if (new URL(r.url()).origin !== url.origin) external.push("non-local request");
    });
    async function shot(name) {
      if (!output) return;
      fs.mkdirSync(output, {recursive:true});
      await page.waitForTimeout(200);
      await page.screenshot({path: path.join(output, name + ".png")});
    }
    const wait = selector => page.locator(selector).first().waitFor();
    const tap = selector => page.locator(selector).first().tap();
    const choose = async (host, app) => {
      await tap('.session[data-machine="' + host + '"]:has-text("' + app + '")');
      await wait('#live[data-state="ok"]');
      const screen = await page.locator("#screen").innerText();
      assert(screen.includes(app.toLowerCase()));
      assert(!screen.includes("HIDDEN_SECRET"));
      assert.equal(await page.locator("#screen b, #screen a, #screen img").count(), 0);
    };
    const arm = async () => {
      await tap("#arm:enabled");
      await wait("#sheet[open]");
      await tap("#sheet-body button.primary");
      await wait("#text");
    };
    await page.goto(base);
    await wait("#pin");
    await shot("01-connect");
    await page.goto("about:blank");
    await page.goto(invitation.url);
    await page.locator(".session").nth(6).waitFor();
    assert.equal(page.url(), base);
    assert.equal(await page.locator(".machine").count(), 4);
    assert.equal(await page.locator(".session").count(), 7);
    const [cached] = await Promise.all([
      page.waitForResponse(response => new URL(response.url()).pathname === "/list" &&
        response.status() === 204),
      tap("#refresh"),
    ]);
    assert.match(cached.request().headers()["x-jterm-catalog"], /^[1-9]\d*$/);
    assert.equal(await page.locator(".session").count(), 7);
    console.log("ok  conditional list / cached sessions kept after HTTP 204");
    await shot("02-machines");
    if (process.env.JTERM_TEST_CHORDS === "1") {
      for (const [host, app] of [["office","Forge"], ["office","Frost"], ["office","Aether"],
        ["lab","Anvil"], ["lab","Ember"], ["studio","Ember"]]) {
        const bytes = () => received(host, app.toLowerCase()), start = bytes();
        await choose(host, app);
        await arm();
        await page.fill("#text", "草稿");
        await tap("#chord-open:enabled");
        await tap('[data-mod="shift"]');
        if (app === "Frost") await shot("02-shift-left");
        await tap('[data-chord="left"]:enabled');
        await tap('[data-mod="ctrl"]:enabled');
        await tap('[data-mod="shift"]');
        await tap("#chord-hold");
        for (let i = 0; i < 2; i++) await tap('[data-chord="right"]:enabled');
        await wait('[data-chord="left"]:enabled');
        await tap("#chord-close");
        assert.equal(await page.inputValue("#text"), "草稿");
        await tap("#lock");
        const expected = Buffer.concat([start, Buffer.from("\x1b[1;2D\x1b[1;6C\x1b[1;6C")]);
        for (let i = 0; bytes().length < expected.length && i < 100; i++) await page.waitForTimeout(20);
        assert.deepEqual(bytes(), expected, host + "/" + app);
        await tap("#back");
        await wait("#machines");
        console.log("ok  touch to PTY, Shift+Left, Ctrl+Shift+Right twice, draft kept", host, app);
      }
    }
    await tap("#search");
    await page.fill("#query", "Ember");
    assert.equal(await page.locator(".session:visible").count(), 3);
    await page.fill("#query", "office Forge");
    assert.equal(await page.locator(".session:visible").count(), 1);
    await page.fill("#query", "unknown");
    await wait("#no-matches");
    await tap("#cancel-search");
    const start = received("office", "forge");
    await choose("office", "Forge");
    assert.equal(await page.locator("#text").isVisible(), false);
    await shot("03-view");
    await tap("#find");
    await wait('#live[data-state="paused"]');
    assert.equal(await page.locator("#arm").isVisible(), false);
    await page.fill("#find-query", "HIDDEN_SECRET");
    assert.equal(await page.innerText("#find-count"), "0 / 0");
    await page.fill("#find-query", "readme.md");
    assert.equal(await page.innerText("#find-count"), "1 / 1");
    assert.equal(await page.locator("#rows mark").allTextContents().then(parts => parts.join("")), "README.md");
    await shot("03-find");
    await tap("#find-close");
    await wait('#live[data-state="ok"]');
    assert.equal(await page.inputValue("#find-query"), "");
    await arm();
    await page.setViewportSize({width: 320, height: 408});
    await page.waitForFunction(() => window.visualViewport.height <= 409 &&
      document.getElementById("workspace").clientHeight <= 409);
    for (const id of ["#screen", "#text", "#send", "#more"]) {
      const bounds = await page.locator(id).boundingBox();
      assert(bounds.width > 0 && bounds.height > 0 && bounds.x >= 0);
      assert(bounds.y >= 0 && bounds.x + bounds.width <= 321 && bounds.y + bounds.height <= 409, id + " " + JSON.stringify(bounds));
    }
    // Count encoded bytes, retain the draft and never send a partial line.
    const oversized = "字".repeat(1333) + "ab";
    await page.locator("#text").fill(oversized);
    assert.equal(await page.getAttribute("#byte-count", "data-over"), "true");
    await tap("#send");
    await wait("#toast");
    assert.match(await page.innerText("#toast"), /4001.*4000/);
    assert.equal(await page.inputValue("#text"), oversized);
    assert.deepEqual(received("office","forge"), start);
    await page.locator("#text").fill("手机端确认");
    assert.equal(await page.locator("#toast").isVisible(), false);
    assert.equal(await page.innerText("#byte-count"), "15 / 4000 B");
    assert.equal(await page.getAttribute("#byte-count", "data-over"), "false");
    await shot("04-keyboard");
    await tap("#send");
    await page.waitForFunction(() => document.getElementById("screen").innerText.includes("手机端确认"));
    await tap("#submit-mode");
    await page.locator("#text").fill(" + insert");
    await tap("#send:enabled");
    await tap('#keys [data-key="ctrl_c"]:enabled');
    await wait("#send:enabled");
    await page.setViewportSize({width:393, height:852});
    await tap("#more");
    await shot("05-keys");
    await tap('#sheet [data-key="escape"]');
    await wait("#send:enabled");
    await tap("#more");
    await page.getByRole("button", {name: "固定方向与翻页键"}).tap();
    await shot("05-navigation");
    await tap('#keys [data-key="page_up"]:enabled');
    await tap('#keys [data-key="page_down"]:enabled');
    await wait("#send:enabled");
    await page.locator("#text").fill("discard me");
    await tap("#back");
    await choose("vault", "Ember");
    assert.equal(await page.locator("#arm").isVisible(), false);
    assert.equal(received("vault", "ember").length, 0);
    await page.goBack();
    await wait("#machines");
    await choose("office", "Forge");
    await arm();
    assert.equal(await page.inputValue("#text"), "");
    assert.equal((await page.locator("#submit-mode").getAttribute("aria-pressed")), "true");
    assert.equal(await page.locator('#keys [data-key="page_up"]').count(), 0);
    const expected = Buffer.concat([start, Buffer.from("手机端确认\r + insert\x03\x1b\x1b[5~\x1b[6~")]);
    assert.deepEqual(received("office","forge"), expected);
    // Drop a genuine reply, after the test PTY accepted the text. A failure
    // must disarm input and display uncertainty, without sending it twice.
    await page.route("**/input", async route => {
      const result = await route.fetch();
      assert.equal(result.status(), 200);
      await route.abort("failed");
    }, {times:1});
    await page.locator("#text").fill("only-once");
    await tap("#send");
    await wait("#warning");
    assert.equal(await page.locator("#text").isVisible(), false);
    assert((await page.innerText("#warning")).includes("可能已执行"));
    await page.waitForTimeout(700);
    assert.deepEqual(received("office","forge"), Buffer.concat([expected, Buffer.from("only-once\r")]));
    await shot("06-unconfirmed");
    await tap("#back");
    await choose("lab", "Anvil");
    await arm();
    await page.locator("#text").fill("jtr-test-grid");
    await tap("#send");
    await page.waitForFunction(() => document.getElementById("screen").innerText.includes("Grid test"));
    assert.equal(await page.getAttribute("#wrap", "aria-pressed"), "false");
    await page.waitForFunction(() => {
      const box = document.getElementById("screen"), cell = box.querySelector(".cursor");
      if (!cell) return false;
      const viewport = box.getBoundingClientRect(), cursor = cell.getBoundingClientRect();
      return box.scrollLeft > 0 && cursor.left >= viewport.left && cursor.right <= viewport.right &&
        cursor.top >= viewport.top && cursor.bottom <= viewport.bottom;
    });
    await page.locator("#text").fill("jtr-test-main");
    await tap("#send:enabled");
    await wait('#wrap[aria-pressed="true"]');
    await tap("#lock");
    // Bring down the entire public relay after the view is armed. The
    // gateway, the host and the PTY stay alive. No draft may survive.
    await arm();
    const saved = received("lab", "anvil");
    await page.locator("#text").fill("must never be delivered");
    fs.writeFileSync(path.join(root, "restart-relay"), "", {flag:"wx",mode:0o600});
    await wait('#live[data-state="bad"]');
    await page.locator('#live[data-state="ok"]').waitFor({timeout:30000});
    assert.equal(await page.locator("#text").isVisible(), false);
    assert.equal(await page.inputValue("#text"), "");
    assert.deepEqual(received("lab","anvil"), saved);
    await arm();
    await page.locator("#text").fill("reconnected");
    await tap("#send");
    await page.waitForFunction(() => document.getElementById("screen").innerText.includes("reconnected"));
    assert.deepEqual(received("lab","anvil"), Buffer.concat([saved, Buffer.from("reconnected\r")]));
    await tap("#lock");
    console.log("ok  relay stop and restart / same PTY / cleared draft / explicit rearm");
    await page.setViewportSize({width:1260,height:780});
    await choose("office","Aether");
    await shot("07-wide");
    await page.reload();
    await page.locator(".session").nth(6).waitFor();
    assert.equal(await page.locator("#screen").isVisible(), false);
    assert.equal(await page.evaluate(() => localStorage.length + sessionStorage.length), 0);
    await tap("#exit");
    await tap("#sheet button.danger");
    await wait("#retry");
    assert.equal(await page.locator("#rows").innerText(), "");
    await tap("#retry");
    await page.locator(".session").nth(6).waitFor();
    const count = Number(process.env.JTERM_TEST_LATENCY_SAMPLES || 0);
    if (count) {
      await page.setViewportSize({width:393, height:852});
      for (const [host, app] of [["lab", "Anvil"], ["office", "Forge"], ["lab", "Ember"],
                                 ["office", "Frost"], ["office", "Aether"]]) {
        await choose(host, app);
        await arm();
        await measureEcho(page, host, app.toLowerCase(), count);
        await tap("#back");
      }
    }
    assert.deepEqual(errors, []);
    assert.deepEqual(external, []);
    console.log("ok  mobile pairing / 4 machines / keyboard / dropped acknowledgement / reload / disconnect");
  } finally { await browser.close(); }
}
run().catch(error => {
  console.error(String(error.message).replace(/#pair=[a-f0-9]+/gi, "#pair=…"));
  process.exitCode = 1;
});
