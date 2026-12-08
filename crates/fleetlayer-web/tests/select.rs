//! Fleetlayer's select (web/select.js) in a real Chrome: the field it draws, its name, the keyboard, type-ahead, a
//! pick's events, a page's script setting the value, Escape in a dialog, a required select left empty, a select
//! added later and a searchable one. Skipped where there's no Chrome, except in CI (as browser_bridge's test of its
//! script).

use std::process::Command;

const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><style>__CSS__</style></head><body>
<form id="f">
<label class="field"><span class="label">Role</span><select class="input" name="role">
<option value="member">Member</option><option value="admin">Admin</option><option value="owner" disabled>Owner</option>
<option value="auditor">Auditor</option><option value="maintainer">Maintainer</option></select></label>
<label for="who">Who</label><select class="input" id="who" name="who" required>
<option value="">Choose someone</option><option value="sam">Sam</option></select>
</form>
<select class="input" id="sess" aria-label="Session" data-search="Find a session">
<option value="a">docs-site on workers</option><option value="b">api on workers</option><option value="c">docs-review on mac</option></select>
<dialog id="d"><select class="input" aria-label="Until"><option value="">No end</option><option value="7">A week</option></select></dialog>
<script>__JS__</script>
<script>
const out = [];
window.onerror = (m) => out.push("error " + m);
const key = (el, k, extra = {}) => el.dispatchEvent(new KeyboardEvent("keydown", { key: k, bubbles: true, cancelable: true, ...extra }));
const role = document.querySelector('select[name="role"]');
let t, list;
const name = (el) => el.getAttribute("aria-labelledby").split(" ").map((id) => document.getElementById(id).textContent).join(" ");
const activeText = () => { const id = t.getAttribute("aria-activedescendant"); return id ? document.getElementById(id).textContent : "-"; };
let changes = 0;
role.addEventListener("change", () => changes++);
setTimeout(() => {
  t = role.nextElementSibling;
  list = t.nextElementSibling;
  out.push("field " + t.getAttribute("role") + " " + name(t) + " " + t.querySelector(".select-value").textContent + " " + role.classList.contains("select-native"));
  t.focus();
  key(t, "ArrowDown");
  out.push("open " + t.getAttribute("aria-expanded") + " " + activeText());
  key(t, "ArrowDown"); key(t, "ArrowDown");
  out.push("skips " + activeText());
  key(t, "Enter");
  out.push("picked " + role.value + " " + changes + " " + t.getAttribute("aria-expanded") + " " + t.querySelector(".select-value").textContent);
  key(t, "m");
  out.push("typed " + t.getAttribute("aria-expanded") + " " + activeText());
  key(t, "a");
  out.push("typed2 " + activeText());
  key(t, "Escape");
  out.push("escaped " + t.getAttribute("aria-expanded") + " " + role.value + " " + changes);
  role.value = "admin";
  out.push("set " + t.querySelector(".select-value").textContent + " " + changes);
  t.click();
  list.querySelectorAll(".select-option")[3].click();
  out.push("clicked " + role.value + " " + changes + " " + t.getAttribute("aria-expanded"));
  key(t, "End"); key(t, "Enter");
  out.push("end " + role.value);
  const who = document.getElementById("who");
  const wt = who.nextElementSibling;
  out.push("placeholder " + wt.classList.contains("is-placeholder") + " " + name(wt));
  document.getElementById("f").reportValidity();
  out.push("invalid " + wt.getAttribute("aria-invalid"));
  const d = document.getElementById("d");
  d.showModal();
  const dt = d.querySelector(".select-trigger");
  dt.focus();
  key(dt, "ArrowDown");
  const esc = !key(dt, "Escape");
  out.push("dialog " + d.open + " " + dt.getAttribute("aria-expanded") + " " + esc + " " + dt.getAttribute("aria-label"));
  d.close();
  const sess = document.getElementById("sess");
  const st = sess.nextElementSibling;
  const sl = st.nextElementSibling;
  const sq = sl.querySelector(".select-search");
  const shown = () => [...sl.querySelectorAll(".select-option")].filter((o) => !o.hidden).length;
  const sActive = () => { const id = sq.getAttribute("aria-activedescendant"); return id ? document.getElementById(id).textContent : "-"; };
  st.focus();
  key(st, "d");
  out.push("search " + st.getAttribute("aria-expanded") + " " + (document.activeElement === sq) + " " + sq.value + " " + shown() + " " + sq.placeholder);
  sq.value = "mac docs";
  sq.dispatchEvent(new Event("input", { bubbles: true }));
  out.push("filtered " + shown() + " " + sActive());
  key(sq, "Enter");
  out.push("searchpick " + sess.value + " " + st.getAttribute("aria-expanded") + " " + (document.activeElement === st) + " (" + sq.value + ") " + shown());
  key(st, "ArrowDown");
  sq.value = "nothing";
  sq.dispatchEvent(new Event("input", { bubbles: true }));
  out.push("none " + shown() + " " + !sl.querySelector(".select-none").hidden + " " + sActive());
  key(sq, "Escape");
  out.push("searchescape " + st.getAttribute("aria-expanded") + " " + (document.activeElement === st) + " " + sess.value);
  const late = document.createElement("div");
  late.innerHTML = '<select class="input" aria-label="Later"><option>One</option></select>';
  document.body.append(late);
  setTimeout(() => {
    out.push("late " + !!late.querySelector(".select-trigger"));
    document.title = "RESULT[" + out.join("|") + "]";
  }, 10);
}, 10);
</script></body></html>"#;

#[test]
fn the_select_works_in_a_real_browser() {
    let names = ["google-chrome", "google-chrome-stable", "chromium", "chromium-browser"].map(String::from);
    let chrome = std::env::var("FLEETLAYER_TEST_CHROME")
        .into_iter()
        .chain(names)
        .find(|name| Command::new(name).arg("--version").output().is_ok_and(|o| o.status.success()));
    let Some(chrome) = chrome else {
        assert!(std::env::var_os("CI").is_none(), "CI has Chrome: the select must be tried in it");
        eprintln!("no Chrome here: the select isn't tried in a browser");
        return;
    };
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("fleetlayer-select-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("page.html");
    let page = PAGE.replace("__CSS__", fleetlayer_web::CSS).replace("__JS__", fleetlayer_web::SELECT_JS);
    std::fs::write(&file, page).unwrap();
    let out = Command::new(&chrome)
        .args(["--headless=new", "--no-sandbox", "--disable-gpu", "--virtual-time-budget=5000"])
        .arg(format!("--user-data-dir={}", dir.join("profile").display()))
        .arg("--dump-dom")
        .arg(format!("file://{}", file.display()))
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let dom = String::from_utf8_lossy(&out.stdout);
    let result = dom.split("RESULT[").nth(1).and_then(|r| r.split(']').next()).unwrap_or_default();
    assert_eq!(
        result.split('|').collect::<Vec<_>>(),
        [
            "field combobox Role Member true",
            "open true Member",
            // Owner is disabled: two steps down from Member land on Auditor.
            "skips Auditor",
            "picked auditor 1 false Auditor",
            "typed true Maintainer",
            "typed2 Maintainer",
            "escaped false auditor 1",
            // A page's script setting the value moves the field, and fires nothing, as with the browser's select.
            "set Admin 1",
            "clicked auditor 2 false",
            "end maintainer",
            "placeholder true Who",
            "invalid true",
            // Escape closes the list and is kept from the dialog, which stays open.
            "dialog true false true Until",
            // A searchable select: a letter opens the list with the focus in its search; every word must match,
            // anywhere; a pick brings the focus back and clears the search; nothing matching says so.
            "search true true d 2 Find a session",
            "filtered 1 docs-review on mac",
            "searchpick c false true () 3",
            "none 0 true -",
            "searchescape false true c",
            "late true",
        ],
        "{dom}"
    );
}
