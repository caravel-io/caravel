// The search of the logbook while somebody types. The server searches, as the log can be long, and its page has all of the result:
// this only takes the parts of that page that changed. Without this script, Enter does the same.
const form = document.querySelector("form.log");
const parts = ["#kinds", "#log"];
let timer, last = 0;

const search = async () => {
  const number = ++last;
  const asked = new URLSearchParams(new FormData(form));
  const address = `/audit?${asked}`;
  try {
    const answer = await fetch(address);
    if (number !== last) return;
    // Whoever is no longer signed in gets another page.
    if (answer.redirected || !answer.ok) throw new Error("no answer");
    const page = new DOMParser().parseFromString(await answer.text(), "text/html");
    if (number !== last) return;
    for (const part of parts) document.querySelector(part).replaceWith(page.querySelector(part));
    history.replaceState(null, "", address);
  } catch {
    if (number === last) document.querySelector("#log").textContent = "The server does not answer. Load the page again.";
  }
};

form.addEventListener("input", () => { clearTimeout(timer); timer = setTimeout(search, 150); });
form.addEventListener("submit", (event) => { event.preventDefault(); clearTimeout(timer); search(); });
