// The list of hosts, which is filtered while somebody types. Without this script, the page has a button, and the server searches.
import { LitElement, html, nothing } from "./lit.js";

const MOST = 200;      // rows at once
const SUGGESTIONS = 1000;
// How well a text fits a host, where less is better, and 3 is not at all. The same rule as `fit` in find.rs: no guesses, as Actions are for
// every host in the list.
const fit = (host, text) => {
  const name = host.name.toLowerCase();
  if (name === text) return 0;
  if (name.startsWith(text)) return 1;
  return name.includes(text) || (host.system !== "-" && host.system.toLowerCase().includes(text)) ? 2 : 3;
};
// The same rule as `is_expression` in find.rs.
const isExpression = (q) => /==|!=|[<>(!]|&&|\|\|| in /.test(q);
const PATH = /[A-Za-z_][\w.]*$/;

const ask = async (address) => {
  const answer = await fetch(address);
  // Whoever is no longer signed in gets another page.
  if (answer.redirected || !answer.ok) throw new Error("no answer");
  return answer.json();
};

class HostList extends LitElement {
  static properties = {
    q: {}, show: {}, hosts: { attribute: false }, fits: { state: true }, problem: { state: true },
    options: { state: true }, chosen: { state: true }, isAsking: { state: true },
  };

  constructor() {
    super();
    Object.assign(this, { q: "", show: "", hosts: [], fits: null, problem: "", options: [], chosen: -1, facts: null, asked: 0 });
  }

  // In the page itself, so that its styles count here too.
  createRenderRoot() { return this; }

  firstUpdated() {
    if (isExpression(this.q)) this.evaluate();
  }

  // The suggestion that the arrow keys chose is always in sight.
  updated(changed) {
    if (changed.has("options")) this.querySelector("#suggestions").scrollTop = 0;
    if (changed.has("chosen")) this.querySelector("#suggestions [aria-selected=true]")?.scrollIntoView({ block: "nearest" });
  }

  // What is typed

  async typed(event) {
    this.q = event.target.value;
    const to = new URLSearchParams({ q: this.q, show: this.show });
    history.replaceState(null, "", this.q || this.show ? `/?${to}` : "/");
    this.problem = "";
    if (isExpression(this.q)) this.evaluate(); else { this.asked++; this.fits = null; }
    await this.learn();
    this.suggest();
  }

  async learn() {
    this.learning ??= ask("/find/facts").then((facts) => { this.facts = facts; }, () => { this.learning = null; });
    await this.learning;
  }

  evaluate() {
    const number = ++this.asked;
    clearTimeout(this.timer);
    this.isAsking = true;
    this.timer = setTimeout(async () => {
      try {
        const { hosts, problem } = await ask(`/find/hosts?${new URLSearchParams({ q: this.q })}`);
        if (number !== this.asked) return;
        // While it is not complete, the list stays as it was.
        this.problem = problem ?? this.hint(hosts);
        if (!problem) this.fits = new Set(hosts);
      } catch {
        if (number === this.asked) this.problem = "the server does not answer; load the page again";
      }
      if (number === this.asked) this.isAsking = false;
    }, 150);
  }

  // The mistake that is easiest to make.
  hint(found) {
    if (found.length || !this.facts) return "";
    for (const [, path, value] of this.q.matchAll(/([A-Za-z_][\w.]*)\s*[!=]=\s*(\d[\w.]*)/g)) {
      if (this.facts[path]?.kind === "text") return `${path} is text, so it needs quotes: "${value}"`;
    }
    for (const [path] of this.q.replace(/"[^"]*"|'[^']*'/g, "").matchAll(/[A-Za-z_]\w*(?:\.\w+)+/g)) {
      const known = Object.keys(this.facts);
      if (!known.some((name) => name === path || name.startsWith(`${path}.`) || path.startsWith(`${name}.`))) return `no host has the fact ${path}`;
    }
    return "";
  }

  // Suggestions

  get input() { return this.querySelector("input"); }

  suggest() {
    this.chosen = -1;
    this.options = [];
    if (!this.facts || !this.input) return;
    const before = this.q.slice(0, this.input.selectionStart);
    const names = Object.keys(this.facts);
    const facts = (found, from) => found.slice(0, SUGGESTIONS)
      .map((text) => ({ text, note: this.facts[text].values.slice(0, 3).join(", "), from, isFact: true }));
    // `?` shows all facts, and `?ip` those with that in their name.
    if (before.startsWith("?")) {
      const part = before.slice(1).trim().toLowerCase();
      this.options = facts(names.filter((name) => name.toLowerCase().includes(part)), 0);
      return;
    }
    const compared = before.match(/([A-Za-z_][\w.]*)\s*(?:==|!=|<=?|>=?)\s*("[^"]*|[\w.]*)$/);
    if (compared) {
      const [, path, begun] = compared;
      const values = this.facts[path]?.values ?? [];
      this.options = values.filter((v) => v !== begun && v.replace(/^"/, "").toLowerCase().startsWith(begun.replace(/^"/, "").toLowerCase()))
        .slice(0, SUGGESTIONS).map((text) => ({ text, note: "", from: before.length - begun.length }));
      return;
    }
    // Not in a text in quotes.
    if ((before.match(/"/g) ?? []).length % 2) return;
    const begun = before.match(PATH)?.[0] ?? "";
    if (begun.length < 2) return;
    const starts = names.filter((name) => name.startsWith(begun) && name !== begun);
    const inside = names.filter((name) => !starts.includes(name) && name !== begun && name.includes(begun));
    this.options = facts([...starts, ...inside], before.length - begun.length);
  }

  take(option) {
    const end = this.input.selectionStart;
    let after = this.q.slice(end);
    if (option.text.endsWith('"') && after.startsWith('"')) after = after.slice(1);
    const text = option.isFact && !after.trim() ? `${option.text} == ` : option.text;
    this.input.value = this.q.slice(0, option.from) + text + after;
    this.input.setSelectionRange(option.from + text.length, option.from + text.length);
    this.input.focus();
    this.typed({ target: this.input });
  }

  key(event) {
    const count = this.options.length;
    if (event.key === "ArrowDown" && !this.q) {
      event.preventDefault();
      this.input.value = "?";
      this.typed({ target: this.input });
      return;
    }
    if (event.key === "Escape" && count) { this.options = []; event.preventDefault(); }
    if (!count) return;
    if (event.key === "ArrowDown") this.chosen = (this.chosen + 1) % count;
    else if (event.key === "ArrowUp") this.chosen = (this.chosen - 1 + count) % count;
    else if (event.key === "Tab" && !event.shiftKey) this.take(this.options[Math.max(this.chosen, 0)]);
    else if (event.key === "Enter" && this.chosen >= 0) this.take(this.options[this.chosen]);
    else return;
    event.preventDefault();
  }

  // The list

  // Somebody is writing the name of a fact, and not that of a host.
  get isBegun() {
    const root = this.q.trim().match(/^([A-Za-z_]\w*)\.[\w.]*$/)?.[1];
    return !!root && !!this.facts && Object.keys(this.facts).some((name) => name.startsWith(`${root}.`));
  }

  get shown() { return this.hosts.filter((h) => !this.show || h[this.show]); }

  get found() {
    const shown = this.shown;
    const q = this.q.trim();
    if (!q || q.startsWith("?")) return shown;
    if (isExpression(q)) return this.fits ? shown.filter((h) => this.fits.has(h.name)) : shown;
    const fits = this.named(shown);
    return !fits.length && this.isBegun ? shown : fits;
  }

  // Those that have what was typed in their name or system. What fits best comes first.
  named(hosts) {
    const text = this.q.trim().toLowerCase();
    const found = hosts.map((h) => [fit(h, text), h]).filter(([how]) => how < 3);
    return found.sort(([a], [b]) => a - b).map(([, h]) => h);
  }

  // Whether the list is what was searched for. While somebody writes an expression or the name of a fact, it can have all hosts.
  get isSure() {
    const q = this.q.trim();
    if (isExpression(q)) return !!this.fits && !this.problem && !this.isAsking;
    return !q || (!q.startsWith("?") && this.named(this.shown).length > 0);
  }

  // Each form is one command, however often it is sent.
  keyFor(name) {
    this.keys ??= new Map();
    if (!this.keys.has(name)) {
      const bytes = [...crypto.getRandomValues(new Uint8Array(32))];
      this.keys.set(name, bytes.map((b) => b.toString(16).padStart(2, "0")).join(""));
    }
    return this.keys.get(name);
  }

  // What can be done to the hosts that are in the list now, if that is the one that was searched for.
  actions(found) {
    if (!this.runs || !found.length) return nothing;
    const hosts = found.length === this.hosts.length ? "*" : found.map((h) => h.name).join(",");
    return html`<details class="drop actions"><summary>Actions</summary><div>
      <form method="post" action="/commands/begin"><input type="hidden" name="token" .value=${this.token}>
        <input type="hidden" name="hosts" .value=${hosts}>
        <button ?disabled=${!this.isSure}>Run a command on ${found.length === 1 ? "1 host" : `${found.length} hosts`}</button></form></div></details>`;
  }

  upgrade(h) {
    const { state, command, version } = h.upgrade;
    const link = (text) => html` <a href="/commands/${command}">${text}</a>`;
    const button = (text) => !version ? nothing : html`
      <form class="upgrade" method="post" action="/hosts/${h.name}/upgrade">
        <input type="hidden" name="token" .value=${this.token}>
        <input type="hidden" name="key" .value=${this.keyFor(h.name)}>
        <input type="hidden" name="id" .value=${h.id}>
        <input type="hidden" name="back" .value=${new URLSearchParams({ q: this.q, show: this.show }).toString()}>
        <button>${text} ${version}</button></form>`;
    if (state === "going") return link("upgrading");
    if (state === "offered") return button("Upgrade to");
    if (state === "failed") return html`<span class="bad">${link("upgrade failed")}</span>${button("Try again with")}`;
    return nothing;
  }

  render() {
    const found = this.found;
    const count = (what) => this.hosts.filter((h) => h[what]).length;
    const counted = (show, number, name) => html`<a href=${show ? `/?show=${show}` : "/"}
      aria-current=${this.show === show ? "true" : nothing}><b>${number}</b> ${name}</a>`;
    return html`
      <div class="finder">
        <div class="search">
          <input type="search" .value=${this.q} placeholder='Name, system, or ? for facts' aria-label="Search hosts"
            role="combobox" aria-expanded=${this.options.length > 0} aria-controls="suggestions" aria-autocomplete="list"
            aria-activedescendant=${this.chosen >= 0 ? `suggestion-${this.chosen}` : nothing}
            autocomplete="off" autocapitalize="off" spellcheck="false"
            @input=${this.typed} @keydown=${this.key} @focus=${this.learn} @blur=${() => { this.options = []; }}>
          <ul id="suggestions" role="listbox" ?hidden=${!this.options.length}
            @mousedown=${(event) => event.preventDefault()}>${this.options.map((option, i) => html`
            <li id="suggestion-${i}" role="option" aria-selected=${i === this.chosen}
              @click=${() => this.take(option)}><code>${option.text}</code> <span>${option.note}</span></li>`)}
          </ul>
        </div>
        <p>${counted("", this.hosts.length, "hosts")}${counted("online", count("online"), "online")}${counted("offline", count("offline"), "offline")}${counted("failed", count("failed"), "failed")}<a href="/waiting"><b>${this.waiting}</b> requests</a></p>
        ${this.actions(found)}
      </div>
      <p class="warn" role="status">${this.problem}</p>
      ${found.length ? html`<div class="wide"><table>
        <thead><tr><th>Name</th><th>State</th><th>Last run</th><th>System</th><th>Caravel</th><th>Last seen</th></tr></thead>
        <tbody>${found.slice(0, MOST).map((h) => html`<tr>
          <th><a href="/hosts/${h.name}">${h.name}</a></th><td><span class=${h.state.color}>${h.state.text}</span></td><td>${h.run}</td>
          <td>${h.system}</td><td>${h.version}${this.upgrade(h)}</td><td>${h.seen}</td></tr>`)}</tbody></table></div>`
        : html`<p class="soft">No host on the horizon fits this.</p>`}
      ${found.length > MOST ? html`<p class="soft">The first ${MOST} of ${found.length}.</p>` : nothing}`;
  }
}
customElements.define("host-list", HostList);

// The list of the server stays until everything is there.
const old = document.getElementById("hosts");
if (old) {
  try {
    const { token, runs, hosts } = await ask("/find/list");
    const input = old.querySelector("input[type=search]");
    const list = document.createElement("host-list");
    Object.assign(list, { token, runs, hosts, q: input.value, show: old.dataset.show, waiting: old.dataset.waiting });
    const [had, at] = [document.activeElement === input, input.selectionStart];
    old.replaceWith(list);
    await list.updateComplete;
    if (had) { list.input.focus(); list.input.setSelectionRange(at, at); }
  } catch {
    // The page works as it is, with the button.
    document.documentElement.classList.add("plain");
  }
}
