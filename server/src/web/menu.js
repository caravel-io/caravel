// Opens and closes the menu. The only script of the web GUI: the policy allows exactly this text, by its hash. All pages work without it.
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
    addEventListener("keydown", (event) => {
      if (event.key === "Escape" && narrow.matches && root.classList.contains("open")) toggle();
    });
    narrow.addEventListener("change", say);
    say();
  });
})();
