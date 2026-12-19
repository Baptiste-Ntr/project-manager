// Sécurité de la webview (issue #4) : un contenu hostile (nom de mod, description, URL Steam, ligne de journal)
// doit rester inerte, et la configuration Tauri doit garder la CSP et les permissions minimales.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const root = path.join(__dirname, "..");
const html = fs.readFileSync(path.join(root, "ui", "index.html"), "utf8");
const conf = JSON.parse(fs.readFileSync(path.join(root, "src-tauri", "tauri.conf.json"), "utf8"));
const caps = JSON.parse(fs.readFileSync(path.join(root, "src-tauri", "capabilities", "default.json"), "utf8"));

function extract(name) {
  const m = html.match(new RegExp(`(?:async )?function ${name}\\([\\s\\S]*?\\n\\}`));
  assert.ok(m, `ui/index.html doit définir ${name}`);
  return m[0];
}
function constLine(name) {
  const m = html.match(new RegExp(`^const ${name} = .*;$`, "m"));
  assert.ok(m, `ui/index.html doit définir ${name}`);
  return m[0];
}
const build = (names, deps, expr) => new Function(`${deps}\n${names.join("\n")}\nreturn ${expr};`)();

const esc = build([constLine("esc")], "", "esc");
const safeUrl = build([constLine("SAFE_URL"), constLine("safeUrl")], "", "safeUrl");
const imgStyle = build([constLine("esc"), constLine("SAFE_URL"), constLine("safeUrl"), extract("imgStyle")], "", "imgStyle");

const PAYLOADS = [
  `<img src=x onerror=alert(1)>`,
  `<script>alert(1)</script>`,
  `"><svg onload=alert(1)>`,
  `' onmouseover='alert(1)`,
  `'); background:url(https://evil.example/x); ('`,
];

test("esc neutralise le HTML et les guillemets", () => {
  for (const p of PAYLOADS) {
    const out = esc(p);
    assert.ok(!/[<>"']/.test(out), `caractère dangereux restant dans : ${out}`);
  }
  assert.equal(esc(null), "");
});

test("safeUrl n'accepte que https et les posters locaux", () => {
  assert.equal(safeUrl("https://images.steamusercontent.com/a.jpg"), "https://images.steamusercontent.com/a.jpg");
  assert.equal(safeUrl("http://poster.localhost/123/mod%20id"), "http://poster.localhost/123/mod%20id");
  for (const bad of ["javascript:alert(1)", "data:text/html,<script>alert(1)</script>", "http://evil.example/x.png",
    "file:///C:/secret.png", "steam://url/x", "https://a.example/x y", "https://a.example/\nx", "//evil.example/x", "", null, undefined]) {
    assert.equal(safeUrl(bad), "", `devrait refuser ${JSON.stringify(bad)}`);
  }
});

test("imgStyle ne peut pas sortir de l'attribut ni du url()", () => {
  assert.equal(imgStyle("javascript:alert(1)"), "");
  const out = imgStyle(`https://cdn.example/a');background:url(https://evil.example/x);('.png`);
  // valeur de l'attribut une fois décodée par le navigateur
  const value = out.match(/^style="([^"]*)"$/)[1].replace(/&#39;/g, "'").replace(/&amp;/g, "&");
  assert.match(value, /^--img:url\('[^'()"\s]*'\)$/);
  // les % déjà présents (posters locaux : ids encodés par le moteur) ne doivent pas être ré-encodés
  assert.match(imgStyle("http://poster.localhost/1/a%20b").replace(/&#39;/g, "'"), /url\('http:\/\/poster\.localhost\/1\/a%20b'\)/);
  assert.ok(!value.includes("evil.example/x);"), "le url() doit rester fermé par le seul dernier guillemet");
});

test("une carte de mod hostile reste inerte", () => {
  const deps = [
    constLine("esc"), constLine("SAFE_URL"), constLine("safeUrl"), extract("imgStyle"), extract("card"),
    `const steam = {42: {preview: "https://cdn.example/a');background:url(//evil)", title: ${JSON.stringify(PAYLOADS[0])}, updated: 0}};
     let detailWid = null, view = "grid"; const keep = new Set();
     const title = it => steam[it.wid]?.title || it.mods[0]?.name;
     const fmtDate = x => String(x), ago = x => String(x), fmtSize = x => String(x), fmtNum = x => String(x);
     const pendingUpdate = () => false, describeModState = () => "", renderModState = () => "";`,
  ].join("\n");
  const card = build([], deps, "card");
  const hostile = {wid: "42", size: 0, mods: [{id: PAYLOADS[1], name: PAYLOADS[0], author: PAYLOADS[2], poster: "javascript:alert(1)", compat: "ok"}]};
  const out = card({it: hostile, on: 0, prob: false, st: "off", recent: false, map: false}, {}, {}, () => ({active: false}));
  for (const bad of ["<img src=x", "<script", "<svg onload", "javascript:"]) {
    assert.ok(!out.includes(bad), `${bad} ne doit pas apparaître tel quel`);
  }
  assert.ok(out.includes("&lt;img src=x"), "le nom hostile doit être affiché comme texte");
  // analyse des balises en respectant les guillemets : aucun attribut on*, aucune balise inattendue
  const tags = out.match(/<[a-zA-Z][^\s>\/]*(?:"[^"]*"|'[^']*'|[^>"'])*>/g) || [];
  const allowed = new Set(["article", "div", "img", "span", "label", "input", "b", "code", "button", "a", "svg", "path"]);
  for (const t of tags) {
    assert.ok(allowed.has(t.match(/^<([a-zA-Z0-9]+)/)[1].toLowerCase()), `balise inattendue : ${t}`);
    assert.ok(!/\son[a-z]+\s*=/i.test(t.replace(/"[^"]*"|'[^']*'/g, '""')), `gestionnaire inline dans : ${t}`);
  }
  assert.ok(!/--img:url\('[^']*(evil|\))/.test(out.replace(/%29/g, "")), "url() CSS non refermé");
});

test("appendLogLine rend le texte, borne les lignes et nettoie les caractères de contrôle", () => {
  const rows = [];
  const el = {
    appendChild: r => rows.push(r),
    get childElementCount() { return rows.length; },
    get firstElementChild() { return {remove: () => rows.shift()}; },
  };
  const document = {createElement: () => ({className: "", textContent: ""})};
  // `document` est global dans la webview : on le fournit à la fonction extraite
  const make = new Function("document", `const LOG_MAX_LINES = 2000, LOG_MAX_LINE_LENGTH = 4000;\n${extract("appendLogLine")}\nreturn appendLogLine;`);
  const append = make(document);
  append(el, `<img src=x onerror=alert(1)>\u0000\u001b[31m`);
  assert.equal(rows[0].textContent, "<img src=x onerror=alert(1)>[31m", "le texte est conservé tel quel, comme texte");
  append(el, "ligne d'erreur", 5, "err");
  assert.equal(rows.at(-1).className, "logline err");
  append(el, "inconnu", 5, "<img src=x onerror=alert(1)>");
  assert.equal(rows.at(-1).className, "logline", "le flux ne peut pas injecter de classe arbitraire");
  rows.length = 0;
  append(el, "x".repeat(10000));
  assert.equal(rows[0].textContent.length, 4000);
  for (let i = 0; i < 20; i++) append(el, `ligne ${i}`, 5);
  assert.equal(rows.length, 5);
  assert.equal(rows.at(-1).textContent, "ligne 19");
});

test("aucun gestionnaire d'événement inline ni eval dans l'interface", () => {
  assert.ok(!/<[a-z][^>]*\son[a-z]+\s*=/i.test(html), "attribut on*= trouvé");
  assert.ok(!/\beval\(|new Function\(|document\.write\(/.test(html), "eval / new Function / document.write interdits");
});

test("la CSP est active et sans exécution inline ni eval", () => {
  const csp = conf.app.security.csp;
  assert.ok(csp && typeof csp === "object", "csp doit être définie");
  assert.equal(csp["default-src"], "'self'");
  for (const k of ["script-src", "default-src", "connect-src", "object-src"]) {
    assert.ok(!/unsafe-inline|unsafe-eval|\*/.test(csp[k] || ""), `${k} ne doit pas autoriser inline/eval/joker`);
  }
  assert.equal(csp["object-src"], "'none'");
  assert.equal(csp["frame-src"], "'none'");
  assert.match(csp["connect-src"], /ipc:/);
  assert.ok(!/http:\/\/(?!poster\.localhost|ipc\.localhost)/.test(Object.values(csp).join(" ")), "pas d'autre origine http");
});

test("les permissions Tauri exposées à l'interface sont limitées au besoin", () => {
  assert.ok(!caps.permissions.includes("core:default"), "core:default est trop large");
  assert.deepEqual([...caps.permissions].sort(), ["core:event:allow-listen", "core:event:allow-unlisten", "core:window:allow-destroy"]);
});

test("le panneau du serveur local n'affiche rien par innerHTML : journaux et notes passent par textContent", () => {
  assert.ok(!/#sr(Log|Note|Meta|Pill|Pw)"\)\.(innerHTML|outerHTML|insertAdjacentHTML)/.test(html), "journal ou note du serveur rendu en HTML");
  assert.ok(/appendLogLine\(el, l\.text, LOG_MAX_LINES, l\.stream\)/.test(html), "les lignes du serveur doivent passer par appendLogLine");
});
