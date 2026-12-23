/** Just enough W3C WebDriver to drive the app, without a client library. */

const ELEMENT = "element-6066-11e4-a52f-4a8ef5f4b1f0";

export class Driver {
  constructor(base, sessionId) {
    this.base = base;
    this.sessionId = sessionId;
  }

  static async start(base, capabilities) {
    const res = await request(base, "POST", "/session", { capabilities: { alwaysMatch: capabilities } });
    return new Driver(base, res.sessionId);
  }

  cmd(method, path, body) {
    return request(this.base, method, `/session/${this.sessionId}${path}`, body);
  }

  async quit() {
    await this.cmd("DELETE", "").catch(() => {});
  }

  /** Runs `fn` in the page. Arguments and results must be JSON. */
  execute(fn, ...args) {
    return this.cmd("POST", "/execute/sync", { script: `return (${fn}).apply(null, arguments)`, args });
  }

  /** As `execute`, for a function returning a promise. */
  executeAsync(fn, ...args) {
    const script = `const done = arguments[arguments.length - 1];
      Promise.resolve((${fn}).apply(null, Array.from(arguments).slice(0, -1)))
        .then((v) => done({ ok: v }), (e) => done({ error: String(e && e.message || e) }));`;
    return this.cmd("POST", "/execute/async", { script, args }).then((r) => {
      if (r.error) throw new Error(r.error);
      return r.ok;
    });
  }

  async find(css) {
    const res = await this.cmd("POST", "/element", { using: "css selector", value: css });
    if (!res?.[ELEMENT]) throw new Error(`no element for ${css}`);
    return new Element(this, res[ELEMENT]);
  }

  /** Types into a React input: the native setter, then the event React listens for. */
  async fill(css, value) {
    const done = await this.execute(
      (sel, v) => {
        const input = document.querySelector(sel);
        if (!input) return false;
        input.focus();
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(input, v);
        input.dispatchEvent(new Event("input", { bubbles: true }));
        return true;
      },
      css,
      value,
    );
    if (!done) throw new Error(`no input for ${css}`);
  }

  async screenshot(file) {
    const fs = await import("node:fs");
    fs.writeFileSync(file, Buffer.from(await this.cmd("GET", "/screenshot"), "base64"));
  }

  /** Polls `check` until it returns something truthy. */
  async waitFor(what, check, timeoutMs = 15_000) {
    const end = Date.now() + timeoutMs;
    let last;
    for (;;) {
      try {
        last = await check();
        if (last) return last;
      } catch (e) {
        last = e;
      }
      if (Date.now() > end) throw new Error(`Timed out waiting for ${what} (last: ${last})`);
      await new Promise((r) => setTimeout(r, 150));
    }
  }

  /** Page text, for asserting on what a user would read. */
  text(css = "body") {
    return this.execute((sel) => document.querySelector(sel)?.innerText ?? "", css);
  }

  /** Clicks the first visible button or link whose text or aria-label matches, inside `scope`. */
  clickByText(label, scope = "body") {
    return this.execute(
      (text, sel) => {
        const root = document.querySelector(sel) ?? document.body;
        // The first line, so a badge such as a Downloads count does not hide the label.
        const matches = (el) =>
          [el.innerText?.trim().split("\n")[0].trim(), el.getAttribute("aria-label"), el.getAttribute("title")].includes(
            text,
          );
        const el = [...root.querySelectorAll("button, a, [role=menuitem], [role=radio], [role=tab]")].find(
          (e) => matches(e) && e.offsetParent !== null && !e.disabled,
        );
        if (!el) return false;
        el.click();
        return true;
      },
      label,
      scope,
    );
  }
}

class Element {
  constructor(driver, id) {
    this.driver = driver;
    this.id = id;
  }

  click() {
    return this.driver.cmd("POST", `/element/${this.id}/click`, {});
  }

  text() {
    return this.driver.cmd("GET", `/element/${this.id}/text`);
  }

  type(value) {
    return this.driver.cmd("POST", `/element/${this.id}/value`, { text: value });
  }
}

async function request(base, method, path, body) {
  const res = await fetch(base + path, {
    method,
    headers: body ? { "content-type": "application/json" } : {},
    body: body ? JSON.stringify(body) : undefined,
  });
  const json = await res.json().catch(() => ({}));
  if (!res.ok || json.value?.error) {
    throw new Error(`WebDriver ${method} ${path}: ${json.value?.error ?? res.status} ${json.value?.message ?? ""}`);
  }
  return json.value;
}
