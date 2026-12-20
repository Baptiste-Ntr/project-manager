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

// ---------------------------------------------------------------- page « Mon serveur » (issue #28)
const srConsts = "const SR_USUAL_SEC = 80, SR_LATE_SEC = 150;\n";
const buildSr = (names, expr) => new Function(`${srConsts}${names.map(extract).join("\n")}\nreturn ${expr};`)();
const srProgress = buildSr(["srProgress"], "srProgress");
const srClock = buildSr(["srClock"], "srClock");
const srSince = buildSr(["srSince"], "srSince");
const srLineLevel = buildSr(["srLineLevel"], "srLineLevel");
const srSummaryText = buildSr(["srSummaryText"], "srSummaryText");
const siCardModel = buildSr(["srSince", "siCardModel"], "siCardModel");

test("démarrage : la barre est plafonnée à 95 % et le délai dépassé n'arrive qu'au-delà du seuil", () => {
  assert.equal(srProgress(0).pct, 0);
  assert.equal(srProgress(40).pct, 50);
  assert.equal(srProgress(80).pct, 95);
  assert.equal(srProgress(5000).pct, 95);
  assert.equal(srProgress(80).late, false);
  assert.equal(srProgress(151).late, true);
  for (const bad of [NaN, -3, undefined, "x"]) assert.deepEqual(srProgress(bad), {pct: 0, late: false});
});

test("durées du démarrage : m:ss et « depuis … »", () => {
  assert.equal(srClock(52), "0:52");
  assert.equal(srClock(125), "2:05");
  assert.equal(srClock(-4), "0:00");
  assert.equal(srSince(20), "moins d'une minute");
  assert.equal(srSince(12 * 60 + 30), "12 min");
  assert.equal(srSince(3600 + 5 * 60), "1 h 05");
});

test("niveau et résumé du journal (lecture seule : aucune insertion de HTML)", () => {
  assert.equal(srLineLevel("WARN : Mod > mod introuvable", "out"), "warn");
  assert.equal(srLineLevel("ERROR: General > boom", "out"), "err");
  assert.equal(srLineLevel("anything", "err"), "err");
  assert.equal(srLineLevel("LOG  : General > WARN dans le texte", "out"), "");
  assert.equal(srSummaryText({lines: 0, warn: 0, err: 0, recent: []}), "Aucun message pour l'instant.");
  assert.equal(srSummaryText({lines: 9, warn: 2, err: 1, recent: ["ERROR: boom"]}), "2 avertissements · 1 erreur · dernier message important : ERROR: boom");
  assert.match(srSummaryText({lines: 1, warn: 1, err: 0, recent: ["W".repeat(500)]}), /…$/);
});

const base = {loading: false, hasState: true, installState: "detected", installing: "", run: null, profile: "servertest", nMods: 18, validCandidates: 0};
const run = o => ({active: true, state: "starting", awaiting: false, mine: true, profile: "servertest", mode: "real", early: false, code: null, elapsed: 30, ...o});

test("carte d'état : un seul bouton principal par état, jamais un faux « En marche »", () => {
  const cases = [
    [{loading: true, hasState: false}, "loading", null],
    [{hasState: false}, "unknown", "refresh"],
    [{installState: "notInstalled"}, "missing", "install"],
    [{installState: "invalid"}, "incomplete", "fix"],
    [{installState: "notInstalled", validCandidates: 1}, "adopt", "adopt"],
    [{}, "ready", "start"],
    [{installing: "install"}, "installing", null],
    [{run: run({})}, "starting", null],
    [{run: run({awaiting: true})}, "password", null],
    [{run: run({state: "running", elapsed: 900})}, "running", null],
    [{run: run({active: false, state: "stopped", code: 0})}, "stopped", "start"],
    [{run: run({active: false, state: "failed", early: true})}, "failed", "start"],
    [{run: run({active: false, state: "failed", mode: "trial"})}, "failed", "test"],
    [{run: run({mine: false, profile: "autre"})}, "other", null],
  ];
  for (const [over, kind, act] of cases) {
    const m = siCardModel({...base, ...over});
    assert.equal(m.kind, kind, JSON.stringify(over));
    assert.equal(m.main ? m.main.act : null, act, kind);
  }
  assert.equal(siCardModel({...base, run: run({})}).verb, "Démarrage…", "tant que le serveur n'a pas annoncé qu'il est prêt");
  assert.equal(siCardModel({...base, run: run({active: false, state: "failed", early: true})}).verb, "Le serveur n'a pas démarré");
  assert.equal(siCardModel({...base, run: run({active: false, state: "failed", early: false})}).verb, "Le serveur s'est arrêté");
  const starting = siCardModel({...base, run: run({state: "starting"})}), running = siCardModel({...base, run: run({state: "running"})});
  assert.ok(!/Arrêter/.test(JSON.stringify(starting)), "pas d'arrêt pendant le démarrage");
  assert.deepEqual(running.alt, {act: "stop", label: "Arrêter le serveur"}, "arrêt proposé seulement quand le serveur est en marche");
  const stopping = siCardModel({...base, run: run({state: "stopping"})});
  assert.equal(stopping.kind, "stopping"); assert.equal(stopping.alt, null); assert.equal(stopping.main, null);
  assert.equal(siCardModel({...base, run: run({state: "stopping", stopSlow: true})}).alt.act, "log", "arrêt trop long : voir le journal, jamais de forçage");
  assert.ok(!/terminer|forcer|kill/i.test(stopping.sub));
});

test("page Mon serveur : le journal reste en textContent, le filtre passe par une classe, le démarrage réel est le défaut", () => {
  assert.ok(!/#srLog"\)\.(innerHTML|outerHTML|insertAdjacentHTML)/.test(html));
  assert.match(extract("srSetFilter"), /classList\.toggle\("only-err"/);
  assert.ok(/mode: trial \? "trial" : "real"/.test(extract("siLaunch")), "le bouton principal lance la vraie partie");
  assert.ok(/srDefaults\?\.worldExists !== true/.test(extract("siLaunch")), "confirmation tant qu'aucun monde n'est détecté");
  const bar = html.slice(html.indexOf('id="siBar"'), html.indexOf('id="siBar"') + 200);
  assert.ok(!/aria-valuenow/.test(bar), "pas d'aria-valuenow sur la barre de durée estimée");
  assert.ok(/invoke\("server_run_stop"\)/.test(extract("siStop")) && /dialog\(/.test(extract("siStop")), "arrêt : confirmation puis commande");
});

test("Rejoindre : un lien de collection Steam (?id=…) est reconnu, pas une liste Mods=/WorkshopItems=", () => {
  const m = html.match(/const col = (\/steamcommunity[^;]+);/);
  assert.ok(m, "détection de collection introuvable");
  const isCol = new Function("txt", `return ${m[1]};`);
  assert.equal(isCol("https://steamcommunity.com/sharedfiles/filedetails/?id=3456789012"), true);
  assert.equal(isCol("Mods=A;B\nWorkshopItems=123;456"), false);
  assert.ok(/data-sv="collhint"/.test(html), "indice visible sur la carte quand la liste de mods est inconnue");
});

test("assistant de premier lancement : lignes de détection et corrections possibles", () => {
  const obRows = buildSr(["obRows"], "obRows");
  const full = {steam:{found:true, path:"C:\\Steam"}, game:{installed:true, path:"C:\\Steam\\g"}, zomboid:{exists:true, path:"C:\\Z", version:"42.1"}, workshop:{installedItems:3}, dedicatedServer:{installed:false}};
  const rows = obRows(full);
  assert.deepEqual(rows.map(r => r.key), ["steam", "game", "zomboid", "mods", "server"]);
  assert.ok(rows.slice(0, 4).every(r => r.ok), "tout est trouvé sauf le serveur dédié");
  assert.equal(rows[4].ok, false);
  assert.equal(rows[0].change, "steam"); assert.equal(rows[2].change, "zomboid"); assert.equal(rows[1].change, null);
  const nosteam = obRows({steam:{found:false}, zomboid:{exists:false}});
  assert.deepEqual(nosteam.map(r => r.key), ["steam", "zomboid"], "sans Steam : on ne parle ni du jeu ni des mods");
  assert.equal(nosteam[0].change, "steam", "Steam introuvable : le joueur peut choisir son dossier");
  assert.equal(obRows(null).length, 1, "détection impossible : un message, pas de plantage");
  assert.ok(/data-ob="choose"/.test(html) && /invoke\("env_choose_path"/.test(html), "bouton de correction relié à la commande");
  assert.ok(!/obRows[^\n]*innerHTML/.test(html));
});

test("Accueil : résumé du solo (vignettes sûres) et carte « Mon serveur »", () => {
  const safeUrlSrc = html.match(/const SAFE_URL = [^\n]+\n/)[0] + html.match(/const safeUrl = [^\n]+\n/)[0];
  const homeSoloSummary = new Function(`${safeUrlSrc}\n${extract("homeSoloSummary")}\nreturn homeSoloSummary;`)();
  const homeServerModel = buildSr(["homeServerModel"], "homeServerModel");
  assert.equal(homeSoloSummary(null), null);
  assert.equal(homeSoloSummary({}), null);
  const st = {mods: ["a", "b", "c"], items: [{mods: [{id: "a", poster: "http://poster.localhost/a.png"}, {id: "b", poster: "javascript:alert(1)"}, {id: "z", poster: "http://poster.localhost/z.png"}]}]};
  const sum = homeSoloSummary(st);
  assert.equal(sum.n, 3);
  assert.deepEqual(sum.thumbs, ["http://poster.localhost/a.png"], "seules les images d'une adresse autorisée, et des mods activés");
  const many = {mods: Array.from({length: 20}, (_, i) => "m" + i), items: [{mods: Array.from({length: 20}, (_, i) => ({id: "m" + i, poster: `http://poster.localhost/${i}.png`}))}]};
  assert.equal(homeSoloSummary(many).thumbs.length, 8, "8 vignettes au plus");
  assert.equal(homeServerModel({}, {active: true, state: "running"}).pill, "En marche");
  assert.equal(homeServerModel({}, {active: true, state: "stopping"}).tone, "w");
  assert.equal(homeServerModel({dedicatedServer: {installed: false}}, null).label, "Installer le serveur");
  assert.equal(homeServerModel({dedicatedServer: {installed: true}, profiles: {count: 1}}, null).label, "Démarrer mon serveur");
  assert.equal(homeServerModel({dedicatedServer: {installed: true}, profiles: {count: 0}}, null).label, "Mettre en place");
});
