// Interface d'installation SteamCMD (issue #3) : formatage, progression et rendu sûr des lignes de journal.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");

const html = fs.readFileSync(path.join(__dirname, "..", "ui", "index.html"), "utf8");
function extract(name) {
  const m = html.match(new RegExp(`(?:async )?function ${name}\\([\\s\\S]*?\\n\\}`));
  assert.ok(m, `ui/index.html doit définir ${name}`);
  return m[0];
}
const build = (names, expr) => new Function(`${names.map(extract).join("\n")}\nreturn ${expr};`)();
const scFmtBytes = build(["scFmtBytes"], "scFmtBytes");
const scFmtElapsed = build(["scFmtElapsed"], "scFmtElapsed");
const scProgressText = build(["scFmtBytes", "scFmtElapsed", "scProgressText"], "scProgressText");

test("tailles lisibles en Mo / Go", () => {
  assert.equal(scFmtBytes(0), "0 Mo");
  assert.equal(scFmtBytes(52428800), "50 Mo");
  assert.equal(scFmtBytes(7184987499), "6,7 Go");
  for (const bad of [-1, NaN, "x", undefined]) assert.equal(scFmtBytes(bad), "—");
});

test("durée écoulée mm:ss, jamais négative ni NaN", () => {
  assert.equal(scFmtElapsed(0), "00:00");
  assert.equal(scFmtElapsed(75_000), "01:15");
  assert.equal(scFmtElapsed(-5), "00:00");
  assert.equal(scFmtElapsed(NaN), "00:00");
});

test("texte de progression : phase + pourcentage, sinon étape, avec taille et durée", () => {
  const run = { step: "Installation…", progress: null, disk: null, started: 1000 };
  assert.equal(scProgressText(run, 1000 + 5000), "Installation… · 00:05");
  run.progress = { label: "Écriture des fichiers", percent: 61.08 };
  run.disk = 3221225472;
  assert.equal(scProgressText(run, 1000 + 65000), "Écriture des fichiers : 61,1 % · 3,0 Go sur le disque · 01:05");
  assert.equal(scProgressText(null, 0), "");
});

test("les lignes de SteamCMD passent par appendLogLine (nœud texte), jamais par innerHTML", () => {
  const log = extract("scLogAdd");
  assert.match(log, /appendLogLine\(/);
  assert.ok(!/innerHTML/.test(log));
  // les écouteurs d'événements n'injectent pas de HTML non plus
  const listeners = html.split("\n").filter(l => /event\.listen\("steamcmd-/.test(l)).join("\n");
  assert.match(listeners, /steamcmd-line/);
  assert.ok(!/innerHTML/.test(listeners), "les écouteurs steamcmd-* ne doivent pas écrire de HTML");
  // aucun attribut on*= dans la section
  const section = html.slice(html.indexOf('id="scBox"'), html.indexOf('id="siStatus"'));
  assert.ok(!/\son[a-z]+\s*=/i.test(section));
});

test("le rendu de la section n'insère que du texte échappé (chemin, branche, build)", () => {
  const render = extract("scRender");
  for (const value of ["target", "sc.buildId", "sc.branch", "b"]) {
    assert.ok(new RegExp(`esc\\(${value.replace(".", "\\.")}\\)`).test(render), `esc(${value}) attendu dans scRender`);
  }
});
