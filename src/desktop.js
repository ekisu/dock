// Run by `browse execute` in its sandbox. Only the video and visible controls
// of this chat are used. No cookies, network interception, or clipboard access.
const button = (name) => page.getByRole("button", { name, exact: true });
const video = page.locator('video[aria-label="Live desktop"]');

async function waitFor(test, ms, failure) {
  const end = Date.now() + ms;
  do {
    const result = await test();
    if (result) return result;
    await page.waitForTimeout(300);
  } while (Date.now() < end);
  throw Error(failure);
}

async function inspect(mode) {
  return await page.evaluate(
    ({ mode, url, tag }) => {
      const v = document.querySelector('video[aria-label="Live desktop"]');
      if (location.href !== url || !v || !v.videoWidth) return null;
      const c = document.createElement("canvas");
      const w = (c.width = v.videoWidth),
        h = (c.height = v.videoHeight);
      const ctx = c.getContext("2d");
      ctx.drawImage(v, 0, 0);
      const pixels = ctx.getImageData(0, 0, w, h).data;
      const light = (x, y) => pixels[(y * w + x) * 4 + 1];
      const mid = Math.floor(w / 2);
      // The default Codex desktop's terminal launcher is the centered >_ icon.
      if (mode === "launcher") {
        if (w < 800 || h < 600) return null;
        const points = [
          [-12, -52],
          [-7, -46],
          [-12, -39],
          [3, -39],
          [9, -39],
        ];
        if (!points.every(([x, y]) => light(mid + x, h + y) > 175)) return null;
        if (light(mid + 6, h - 50) > 185 || light(mid - 15, h - 60) > 185)
          return null;
        return { w, h };
      }
      if (document.activeElement !== v) return null;
      // Recognize only the default centered 116 by 41 terminal (10x19 glyphs).
      const left = mid - 590,
        top = Math.floor(h / 2) - 365;
      if (
        left < 0 ||
        top < 0 ||
        light(left - 2, top + 2) < 95 ||
        light(left + 2, top - 3) < 120
      )
        return null;
      const glyph = (col, row) => {
        const values = [];
        for (let y = 2; y < 17; y++)
          for (let x = 0; x < 10; x++)
            values.push(light(left + 10 * col + x, top + 19 * row + y));
        return values;
      };
      const ink = (col, row) => glyph(col, row).filter((p) => p > 110).length;
      if (mode === "prompt") {
        return (
          Array.from({ length: 6 }, (_, i) => ink(i, 0)).every(
            (n) => n > 10 && n < 95,
          ) &&
          Array.from(
            { length: 9 },
            (_, i) => ink(36 + i * 8, 0) + ink(i * 10, 1),
          ).every((n) => n < 4)
        );
      }
      // Learn the 16 digits from the same video frame, before reading the
      // length-prefixed hex output. Rust independently checks the full digest.
      const alphabet = "0123456789abcdef";
      const samples = Array.from(alphabet, (_, i) => glyph(i, 0));
      if (samples.some((g) => !g.some((p) => p > 120))) return null;
      function digit(col, row) {
        const g = glyph(col, row);
        let best = Infinity,
          value = "";
        for (let i = 0; i < 16; i++) {
          let dist = 0;
          for (let j = 0; j < g.length; j++)
            dist += Math.abs(g[j] - samples[i][j]);
          if (dist < best) {
            best = dist;
            value = alphabet[i];
          }
        }
        return best < 4400 ? value : "?";
      }
      const read = (col, row, len) =>
        Array.from({ length: len }, (_, i) => digit(col + i, row)).join("");
      if (read(16, 0, tag.length) !== tag) return null;
      if (mode === "ready") return true;
      const size = read(16 + tag.length, 0, 4);
      if (!/^[a-f0-9]{4}$/.test(size)) return null;
      const n = parseInt(size, 16);
      if (n < 64 || n > 3600) return null;
      let result = "";
      for (let pos = 0; pos < n; pos += 96)
        result += read(0, 1 + pos / 96, Math.min(96, n - pos));
      return result.includes("?") ? null : result;
    },
    { mode, url: input.url, tag: input.tag },
  );
}
async function typeLine(text) {
  await page.evaluate(async (text) => {
    const video = document.querySelector('video[aria-label="Live desktop"]');
    const row = "1234567890-=[]\\;',./`";
    const codes = [..."1234567890"]
      .map((n) => "Digit" + n)
      .concat(
        "Minus",
        "Equal",
        "BracketLeft",
        "BracketRight",
        "Backslash",
        "Semicolon",
        "Quote",
        "Comma",
        "Period",
        "Slash",
        "Backquote",
      );
    const shift = '!@#$%^&*()_+{}|:"<>?~';
    const send = (type, key, code, shiftKey) => {
      if (!video || document.activeElement !== video)
        throw Error("Remote desktop lost focus");
      video.dispatchEvent(
        new KeyboardEvent(type, {
          key,
          code,
          shiftKey,
          bubbles: true,
          cancelable: true,
        }),
      );
    };
    for (const key of text) {
      const upper = shift.includes(key) || /[A-Z]/.test(key);
      const code =
        key === " "
          ? "Space"
          : /[a-zA-Z]/.test(key)
            ? "Key" + key.toUpperCase()
            : codes[(upper ? shift : row).indexOf(key)];
      if (!code) throw Error("Unsupported key");
      if (upper) send("keydown", "Shift", "ShiftLeft", true);
      send("keydown", key, code, upper);
      send("keyup", key, code, upper);
      if (upper) send("keyup", "Shift", "ShiftLeft", false);
      await new Promise((resolve) => setTimeout(resolve, 6));
    }
  }, text);
  await page.keyboard.press("Enter");
}

async function launch() {
  const { w, h } = await waitFor(
    () => inspect("launcher"),
    12000,
    "No supported terminal launcher in the cloud desktop",
  );
  const b = await video.boundingBox();
  const scale = Math.min(b.width / w, b.height / h);
  await page.mouse.click(
    b.x + b.width / 2,
    b.y + b.height / 2 + (h / 2 - 43) * scale,
  );
  await waitFor(
    () => inspect("prompt"),
    6000,
    "Expected a fresh default cloud terminal; check the desktop layout",
  );
}

// Only a successfully authenticated, idle chat may be taken over.
async function run() {
  if (page.url() !== input.url)
    throw Error("Sign in to Codex Web and open the configured chat");
  await button("Desktop").waitFor({ timeout: 18000 });
  if (await button("Stop").count())
    throw Error("Wait for the cloud agent to finish first");
  await button("Desktop").click();
  await button("Take over").waitFor({ timeout: 35000 });
  await button("Take over").click();
  try {
    await button("Return control").waitFor({ timeout: 8000 });
    await launch();
    await typeLine(input.reader);
    await waitFor(
      () => inspect("ready"),
      7000,
      "No confirmation from the cloud terminal; command not sent",
    );
    await typeLine(input.request);
    const frame = await waitFor(
      () => inspect("result"),
      32000,
      "No complete response; command may have run, do not retry blindly",
    );
    await page.keyboard.press("Control+d");
    return "DOCK:" + frame;
  } finally {
    if (await button("Return control").count())
      await button("Return control").click();
  }
}
return await run();
