// Opens and closes the menus, and leaves the page when the session has ended. The policy allows exactly this text, by its hash. All pages work without it.
(() => {
  const root = document.documentElement;
  const narrow = matchMedia("(max-width: 50rem)");
  // A browser can be set to keep nothing.
  const read = (store, key) => { try { return window[store].getItem(key); } catch { return null; } };
  const keep = (store, key, value) => { try { window[store].setItem(key, value); } catch { } };
  // Before anything is drawn, so that nothing jumps. A page that loads itself again keeps its menu as it was.
  root.classList.add("js");
  root.classList.toggle("slim", read("localStorage", "menu") === "slim");
  root.classList.toggle("open", read("sessionStorage", "menu") === location.pathname);
  addEventListener("DOMContentLoaded", () => {
    const button = document.getElementById("menu");
    const say = () => button.setAttribute("aria-expanded",
      narrow.matches ? root.classList.contains("open") : !root.classList.contains("slim"));
    const toggle = () => {
      if (narrow.matches) {
        keep("sessionStorage", "menu", root.classList.toggle("open") ? location.pathname : "");
      } else {
        keep("localStorage", "menu", root.classList.toggle("slim") ? "slim" : "");
      }
      say();
    };
    button.addEventListener("click", toggle);
    // Menus that drop down close with a click elsewhere, or with Escape.
    const close = (except) => document.querySelectorAll("details.drop[open]").forEach((menu) => { if (!menu.contains(except)) menu.open = false; });
    addEventListener("click", (event) => close(event.target));
    addEventListener("keydown", (event) => {
      if (event.key === "Escape") close(null);
      if (event.key === "Escape" && narrow.matches && root.classList.contains("open")) toggle();
    });
    narrow.addEventListener("change", say);
    say();
  });
  // A page that somebody writes or searches in stays while the session goes on, and the browser itself looks only once. So this looks again:
  // what is on the page must not stay there when the session has ended. Such a look is no use, and its answer says how long it can take.
  const look = async () => {
    let next = 60;
    try {
      const answer = await fetch("/idle/form");
      if (answer.status === 403) return location.replace("/idle");
      next = Math.min(parseInt(answer.headers.get("refresh")) || next, 600);
    } catch { }
    setTimeout(look, next * 1000);
  };
  setTimeout(look, 60000);
})();
