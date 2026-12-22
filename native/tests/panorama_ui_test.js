"use strict";

const assert = require("assert");
const fs = require("fs");
const path = require("path");
const vm = require("vm");

const scriptPath = path.join(__dirname, "..", "panorama_ui.js");
const scriptSource = fs.readFileSync(scriptPath, "utf8");

function makePanel(opts = {}) {
  const attrs = Object.assign({}, opts.attrs || {});
  const classes = new Set(opts.classes || []);
  const events = {};
  const children = [];
  const panel = {
    id: opts.id || "",
    paneltype: opts.paneltype || "Panel",
    visible: opts.visible !== undefined ? opts.visible : true,
    enabled: opts.enabled !== undefined ? opts.enabled : true,
    text: opts.text || "",
    style: {},
    hittest: false,
    html: false,
    _valid: true,
    _parent: null,
    _children: children,
    _events: events,
    IsValid() { return this._valid; },
    GetParent() { return this._parent; },
    GetChildCount() { return children.length; },
    GetChild(i) { return children[i]; },
    GetAttributeString(k, def) { return Object.prototype.hasOwnProperty.call(attrs, k) ? attrs[k] : (def || ""); },
    SetAttributeString(k, v) { attrs[k] = String(v); },
    BHasClass(c) { return classes.has(c); },
    AddClass(c) { classes.add(c); },
    RemoveClass(c) { classes.delete(c); },
    SetImage() {},
    SetScaling() {},
    MoveChildBefore() {},
    DeleteAsync() {
      this._valid = false;
      if (this._parent) {
        const idx = this._parent._children.indexOf(this);
        if (idx >= 0) this._parent._children.splice(idx, 1);
      }
    },
    BHasKeyFocus() { return false; },
    BHasDescendantKeyFocus() { return false; },
    SetPanelEvent(ev, fn) { events[ev] = fn; },
    FindChildTraverse(id) {
      if (this.id === id) return this;
      for (const ch of children) {
        const hit = ch.FindChildTraverse(id);
        if (hit) return hit;
      }
      return null;
    },
    FindChildrenWithClassTraverse(cls) {
      const out = [];
      const walk = (p) => {
        if (p.BHasClass(cls)) out.push(p);
        for (const ch of p._children) walk(ch);
      };
      walk(this);
      return out;
    },
    addChild(ch) {
      ch._parent = this;
      children.push(ch);
      return ch;
    },
  };
  return panel;
}

function createHarness(rootOpts) {
  const root = makePanel(rootOpts || { id: "DashboardRoot", paneltype: "DOTADashboard" });
  const messages = [];
  const scheduled = [];
  const destroyed = [];
  const released = [];
  let nextParticle = 10;
  let gameState = 0; // 0 = menu
  let beforePreGame = true;
  let validEntitiesThrow = false;
  let nowMs = 1_700_000_000_000;

  const MockDate = function (...args) {
    return new Date(...args);
  };
  MockDate.now = () => nowMs;

  const sandbox = {
    Date: MockDate,
    Math,
    Object,
    Array,
    String,
    Number,
    Boolean,
    RegExp,
    JSON,
    parseInt,
    parseFloat,
    isNaN,
    DSL_IPC: "DSL_deadbeef01234567_",
    DOTA_GameState: { DOTA_GAMERULES_STATE_PRE_GAME: 4 },
    ParticleAttachment_t: {
      PATTACH_ABSORIGIN_FOLLOW: 1,
      PATTACH_CUSTOMORIGIN: 2,
      PATTACH_POINT_FOLLOW: 4,
    },
    $: {
      GetContextPanel: () => root,
      Msg: (m) => messages.push(String(m)),
      Localize: (tok) => tok,
      Schedule: (delay, fn) => { scheduled.push({ delay, fn }); },
      DispatchEvent: () => {},
      CreatePanel: (paneltype, parent, id) => {
        const p = makePanel({ paneltype, id });
        if (parent && parent.addChild) parent.addChild(p);
        return p;
      },
    },
    Game: {
      GetState: () => gameState,
      GameStateIsBefore: () => beforePreGame,
    },
    Players: {
      GetLocalPlayer: () => 0,
      GetPlayerHeroEntityIndex: () => -1,
      GetPlayerSelectedHero: () => "",
    },
    Entities: {
      GetAllEntities: () => [42],
      GetAllHeroEntities: () => [],
      IsValidEntity: (ent) => {
        if (validEntitiesThrow) throw new Error("entity list unavailable");
        return ent === 42;
      },
      GetUnitName: (ent) => (ent === 42 ? "npc_dota_hero_test" : ""),
      GetClassname: () => "",
      IsRealHero: () => false,
      GetPlayerOwnerID: () => 0,
    },
    Particles: {
      CreateParticle: () => nextParticle++,
      SetParticleControlEnt: () => {},
      SetParticleControl: () => {},
      DestroyParticleEffect: (p, immediate) => destroyed.push({ p, immediate }),
      ReleaseParticleIndex: (p) => released.push(p),
    },
  };
  sandbox.globalThis = sandbox;
  return {
    root,
    sandbox,
    messages,
    scheduled,
    destroyed,
    released,
    setGameState(s) { gameState = s; },
    setBeforePreGame(v) { beforePreGame = v; },
    setValidEntitiesThrow(v) { validEntitiesThrow = v; },
    advanceTime(ms) { nowMs += ms; },
    inject(ipc = "DSL_deadbeef01234567_") {
      sandbox.DSL_IPC = ipc;
      vm.runInNewContext(scriptSource, sandbox, { filename: "panorama_ui.js" });
    },
    drainScheduled(limit = 50) {
      let ran = 0;
      while (scheduled.length > 0 && ran < limit) {
        const batch = scheduled.splice(0, scheduled.length);
        for (const item of batch) {
          item.fn();
          ran++;
        }
        break;
      }
    },
  };
}

// 1. Per-session IPC token capture, zeroing, and loop deduplication
{
  const h = createHarness();
  h.inject("DSL_aabbccdd11223344_");

  // Token must be cleared from global and never exposed on __DSL.
  assert.strictEqual(h.sandbox.DSL_IPC, "");
  assert.strictEqual(h.sandbox.__DSL.ipc, undefined);
  assert.strictEqual(h.root.GetAttributeString("dsl_loop_seq", ""), "1");
  assert.ok(h.messages.some((m) => m === "DSL_aabbccdd11223344_LOOP dash"));
  assert.ok(h.messages.some((m) => m === "DSL_aabbccdd11223344_MENU 1"));
  assert.ok(h.messages.every((m) => m.startsWith("DSL_aabbccdd11223344_")));

  const loop1 = h.root.GetAttributeString("dsl_loop", "");
  const countAfterFirst = h.messages.length;

  // Immediate re-injection (<2000ms) must be deduplicated cleanly.
  h.advanceTime(500);
  h.inject("DSL_aabbccdd11223344_");
  assert.strictEqual(h.root.GetAttributeString("dsl_loop_seq", ""), "1");
  assert.strictEqual(h.root.GetAttributeString("dsl_loop", ""), loop1);
  assert.strictEqual(h.messages.length, countAfterFirst);
  assert.strictEqual(h.sandbox.DSL_IPC, "");

  // Stale heartbeat (>4500ms freeze) starts seq 2 with a distinct token; old callbacks self-exit.
  const staleCallbacks = h.scheduled.splice(0, h.scheduled.length);
  h.advanceTime(5000);
  h.inject("DSL_aabbccdd11223344_");
  assert.strictEqual(h.root.GetAttributeString("dsl_loop_seq", ""), "2");
  const loop2 = h.root.GetAttributeString("dsl_loop", "");
  assert.notStrictEqual(loop2, loop1);

  const countBeforeStale = h.messages.length;
  for (const cb of staleCallbacks) cb.fn();
  assert.strictEqual(h.messages.length, countBeforeStale, "stale loop callbacks must not emit IPC");
}

// 2. Key normalization in DSLSetGems, DSLSetEthereals, and DSLSetKinetics
{
  const h = createHarness();
  h.inject();
  h.sandbox.DSLSetGems(
    [["ColorA", "FF00AA"]],
    { "MixedCase_Item": "ColorA" },
    [["MixedCase_Item", "file://{images}/icon.png"]],
  );
  assert.strictEqual(h.sandbox.__DSL.gems.picks["mixedcase_item"], "ColorA");
  assert.strictEqual(h.sandbox.__DSL.gems.icons["mixedcase_item"], "file://{images}/icon.png");

  h.sandbox.DSLSetEthereals([[15, "Glow", "FF0000", 1, 0]], { "Upper_Item": [15, "ColorA"] });
  assert.deepStrictEqual(h.sandbox.__DSL.eth.picks["upper_item"], [15, "ColorA"]);

  h.sandbox.DSLSetKinetics(
    { "NPC_DOTA_HERO_TEST": [[1, "Kinetic One"]] },
    { "NPC_DOTA_HERO_TEST": [1] },
  );
  assert.deepStrictEqual(h.sandbox.__DSL.kin.gems["npc_dota_hero_test"], [[1, "Kinetic One"]]);
  assert.deepStrictEqual(h.sandbox.__DSL.kin.picks["npc_dota_hero_test"], [1]);
}

// 3. Field sanitization in persona switch IPC (\t, \r, \n, | replaced by spaces)
{
  const h = createHarness();
  const page = makePanel({ paneltype: "DOTAHeroPageNewV2", classes: ["DashboardPage"], visible: true });
  const heroName = makePanel({ id: "HeroName" });
  heroName.addChild(makePanel({ classes: ["TitleExtraLarge"], text: "Dirty\tHero|Name\r\nInject" }));
  page.addChild(heroName);
  const sel = makePanel({ id: "PersonaSelector" });
  const pb = makePanel({ id: "PersonaInvisibleButton" });
  const db = makePanel({ id: "DefaultCosmeticGroupButton" });
  sel.addChild(pb);
  sel.addChild(db);
  page.addChild(sel);
  h.root.addChild(page);

  h.inject("DSL_tok_");
  assert.strictEqual(typeof pb._events.onactivate, "function");
  h.messages.length = 0;
  pb._events.onactivate();

  const pickMsg = h.messages.find((m) => m.startsWith("DSL_tok_PICK "));
  assert.ok(pickMsg, "expected PICK message from persona button");
  assert.strictEqual(pickMsg, "DSL_tok_PICK 0|@persona\tDirty Hero Name  Inject\ton");
  assert.ok(!/[\r\n]/.test(pickMsg), "sanitized IPC line must not contain CR/LF");
}

// 4. Glow cleanup on MENU 1 -> 0 destroys and releases particles even if Entities throws
{
  const h = createHarness();
  h.inject("DSL_glow_");
  h.sandbox.DSLSetGlows([
    {
      npc: "npc_dota_hero_test",
      fx: "particles/test_glow.vpcf",
      cps: [[0, "PATTACH_ABSORIGIN_FOLLOW", ""]],
      place: 0,
    },
  ]);
  // Run scheduled glow tick so pendingGlows installs glowList, then next tick spawns particle 10.
  h.drainScheduled();
  h.drainScheduled();

  // Transition MENU 1 -> 0 while Entities.IsValidEntity throws: particle must still be destroyed & released.
  h.setGameState(4);
  h.setValidEntitiesThrow(true);
  h.drainScheduled();

  assert.ok(h.messages.includes("DSL_glow_MENU 0"));
  assert.deepStrictEqual(h.destroyed, [{ p: 10, immediate: true }]);
  assert.deepStrictEqual(h.released, [10]);
}

function buildItemDetailsPopup(popupMgrId, itemName, enabled = true) {
  const mgr = makePanel({ id: popupMgrId });
  const popup = mgr.addChild(makePanel({ paneltype: "PopupItemDetails" }));
  const page = popup.addChild(makePanel({ paneltype: "DOTAOwnedItemDetailsPage", classes: ["SubpageRoot", "IsPopup", "DashboardPage"] }));
  page.addChild(makePanel({ id: "ItemName", paneltype: "Label", text: itemName }));
  const rare = page.addChild(makePanel({ id: "RareSocketPanel", enabled }));
  const gem = rare.addChild(makePanel({ classes: ["GemContainer", "RareGemSocket", "FullSocket"], enabled }));
  const gemType = gem.addChild(makePanel({ classes: ["GemType"] }));
  gemType.addChild(makePanel({ paneltype: "Label", text: "Prismatic Gem" }));
  const controls = gem.addChild(makePanel({ classes: ["GemControls"], enabled }));
  const nativeReplace = controls.addChild(makePanel({ id: "ReplaceGem", paneltype: "Button", enabled }));
  const footer = rare.addChild(makePanel({ classes: ["EditSectionFooter"], enabled: false }));
  return { mgr, popup, gem, controls, nativeReplace, footer };
}

// 5. Strategy phase (inMenu = false, preGame = true) wires gem buttons on both HUD and DashboardPopupManager,
//    opens the gem picker above HUD z-indices, closes it on entering active match, and skips active-match popups.
{
  // HUD popup (e.g. opened from StrategyScreen via PopupManager)
  const hud = createHarness({ id: "DotaHud", paneltype: "DOTAHud" });
  hud.setGameState(3); // strategy phase
  hud.setBeforePreGame(true);
  const { mgr, nativeReplace, footer } = buildItemDetailsPopup("PopupManager", "Sample Item", false);
  hud.root.addChild(mgr);
  hud.inject("DSL_strat_");
  assert.ok(hud.messages.includes("DSL_strat_LOOP hud"), "HUD root with PopupItemDetails must stay classified as hud");
  hud.sandbox.DSLSetGems([["ColorA", "FF00AA"]], {}, []);
  hud.advanceTime(150);
  hud.drainScheduled();

  const btn = hud.root.FindChildTraverse("DSLGemButton");
  assert.ok(btn && btn.visible && btn.enabled, "expected wired gem button in HUD during strategy phase");
  assert.strictEqual(hud.root.FindChildTraverse("RareSocketPanel").enabled, true, "disabled RareSocketPanel ancestor should be re-enabled");
  assert.strictEqual(nativeReplace.visible, false, "native ReplaceGem should be hidden");
  const extBtn = hud.root.FindChildTraverse("DSLExtractRareBtn");
  assert.ok(extBtn && extBtn.visible && extBtn.enabled, "expected enabled extract rare button");
  assert.strictEqual(footer.enabled, true, "disabled rare footer ancestor should be re-enabled");

  btn._events.onactivate();
  const pop = hud.root.FindChildTraverse("DSLGemPopup");
  assert.ok(pop && pop.style.zIndex === "2000", "expected gem picker popup above HUD overlays");

  // Transition to active match closes any open gem picker and ignores new item details popups.
  hud.setGameState(5);
  hud.setBeforePreGame(false);
  hud.advanceTime(600);
  hud.drainScheduled();
  assert.strictEqual(hud.root.FindChildTraverse("DSLGemPopup"), null, "gem picker should close on active match");

  const late = buildItemDetailsPopup("PopupManager", "Late Item");
  late.popup.id = "LatePopup";
  mgr.addChild(late.popup);
  hud.advanceTime(600);
  hud.drainScheduled();
  assert.strictEqual(late.popup.FindChildTraverse("DSLGemButton"), null, "active match must not wire gem buttons");

  // Dashboard popup under DashboardPopupManager during strategy phase
  const dash = createHarness({ id: "DotaDashboard", paneltype: "DOTADashboard" });
  dash.setGameState(3);
  dash.setBeforePreGame(true);
  const dp = buildItemDetailsPopup("DashboardPopupManager", "Sample Item");
  dash.root.addChild(dp.mgr);
  dash.inject("DSL_dashstrat_");
  dash.sandbox.DSLSetGems([["ColorA", "FF00AA"]], {}, []);
  dash.advanceTime(150);
  dash.drainScheduled();
  const dbtn = dp.popup.FindChildTraverse("DSLGemButton");
  assert.ok(dbtn && dbtn.visible, "expected wired gem button in DashboardPopupManager during strategy phase");
}

// 6. DSL_REBIND restarts only the matching loop kind when heartbeat is still fresh (e.g. second match HUD rebind).
{
  const h = createHarness({ id: "DotaHud", paneltype: "DOTAHud" });
  h.inject("DSL_rb_");
  assert.strictEqual(h.root.GetAttributeString("dsl_loop_seq", ""), "1");
  const oldLoop = h.root.GetAttributeString("dsl_loop", "");
  const oldCallbacks = h.scheduled.splice(0, h.scheduled.length);

  // Mismatched rebind kind is ignored and cleared.
  h.advanceTime(200);
  h.sandbox.DSL_REBIND = "dash";
  h.inject("DSL_rb_");
  assert.strictEqual(h.sandbox.DSL_REBIND, "");
  assert.strictEqual(h.root.GetAttributeString("dsl_loop_seq", ""), "1");

  // Matching rebind kind increments sequence, emits LOOP hud, and retires old callbacks.
  h.messages.length = 0;
  h.sandbox.DSL_REBIND = "hud";
  h.inject("DSL_rb_");
  assert.strictEqual(h.sandbox.DSL_REBIND, "");
  assert.strictEqual(h.root.GetAttributeString("dsl_loop_seq", ""), "2");
  assert.notStrictEqual(h.root.GetAttributeString("dsl_loop", ""), oldLoop);
  assert.ok(h.messages.includes("DSL_rb_LOOP hud"));

  const msgCount = h.messages.length;
  for (const cb of oldCallbacks) cb.fn();
  assert.strictEqual(h.messages.length, msgCount, "superseded HUD loop callbacks must self-exit");
}

// Rebinding must release existing effects and cancel pending creation callbacks.
for (const created of [true, false]) {
  const h = createHarness();
  const spawned = [];
  h.sandbox.Particles.CreateParticle = function () {
    const id = 10 + spawned.length;
    spawned.push(id);
    return id;
  };
  h.inject();
  h.sandbox.DSLSetGlows([{ npc: "npc_dota_hero_test", fx: "particles/test_glow.vpcf",
    cps: [[0, "PATTACH_ABSORIGIN_FOLLOW", ""]], place: 0 }]);
  if (created) {
    h.drainScheduled();
    h.drainScheduled();
    assert.deepStrictEqual(spawned, [10]);
  }
  h.advanceTime(5000);
  h.inject();
  h.drainScheduled();
  h.drainScheduled();
  h.setGameState(4);
  h.drainScheduled();
  assert.deepStrictEqual(spawned, created ? [10] : []);
  assert.deepStrictEqual(h.released, spawned);
  assert.deepStrictEqual(h.destroyed.map(d => d.p), spawned);
}

// 7. Hidden dashboard during an active match (nextDelay = 2.0s) must not be hijacked by DSL_REBIND = "hud"
//    or by heartbeat aging just past 2000ms.
{
  const h = createHarness({ id: "DashboardRoot", paneltype: "DOTADashboard", visible: false });
  h.setGameState(5);
  h.setBeforePreGame(false);
  h.inject("DSL_match_");
  assert.strictEqual(h.root.GetAttributeString("dsl_loop_seq", ""), "1");
  const loop1 = h.root.GetAttributeString("dsl_loop", "");
  h.advanceTime(2100);
  h.sandbox.DSL_REBIND = "hud";
  h.inject("DSL_match_");
  assert.strictEqual(h.sandbox.DSL_REBIND, "");
  assert.strictEqual(h.root.GetAttributeString("dsl_loop_seq", ""), "1");
  assert.strictEqual(h.root.GetAttributeString("dsl_loop", ""), loop1);
  // Empty DSL_REBIND at 2100ms must also leave the healthy 2s-throttled dash loop intact.
  h.inject("DSL_match_");
  assert.strictEqual(h.root.GetAttributeString("dsl_loop_seq", ""), "1");
  assert.strictEqual(h.root.GetAttributeString("dsl_loop", ""), loop1);
}

// 8. Cross-panel dashboard rebind (distinct V8 globalThis sharing one root panel) still releases old particles.
{
  const h1 = createHarness({ id: "DashboardRoot", paneltype: "DOTADashboard" });
  h1.inject("DSL_cross_");
  h1.sandbox.DSLSetGlows([{
    npc: "npc_dota_hero_test",
    fx: "particles/test_glow.vpcf",
    cps: [[0, "PATTACH_ABSORIGIN_FOLLOW", ""]],
    place: 0,
  }]);
  h1.drainScheduled();
  h1.drainScheduled();
  assert.strictEqual(h1.destroyed.length, 0);

  // Second V8 context shares the same root panel attributes (like another child panel in Panorama).
  const h2 = createHarness();
  h2.sandbox.$.GetContextPanel = () => h1.root;
  h2.sandbox.DSL_REBIND = "dash";
  h2.inject("DSL_cross_");
  assert.strictEqual(h1.root.GetAttributeString("dsl_loop_seq", ""), "2");

  // Next scheduled callback of the superseded panel releases its own glowFx particles cleanly.
  h1.drainScheduled();
  assert.deepStrictEqual(h1.destroyed, [{ p: 10, immediate: true }]);
  assert.deepStrictEqual(h1.released, [10]);
}

// 9. Menu item-host glow is destroyed & released even if DSLSetItemHosts({}) arrives before DSLSetGlows([]).
{
  const h = createHarness();
  h.sandbox.Entities.IsValidEntity = (ent) => ent === 42 || ent === 99;
  h.inject("DSL_hostleak_");
  h.sandbox.DSLSetItemHosts({ "models/item_test.vmdl": [[99, 777, 42, -1, 1]] });
  h.sandbox.DSLSetGlows([{
    npc: "npc_dota_hero_test",
    item: "models/item_test.vmdl",
    fx: "particles/item_glow.vpcf",
    cps: [[0, "PATTACH_ABSORIGIN_FOLLOW", ""]],
    place: 3,
  }]);
  h.drainScheduled();
  h.drainScheduled();
  assert.strictEqual(h.destroyed.length, 0);

  // Removing item from preset clears itemHosts first, then schedules DSLSetGlows([]).
  h.sandbox.DSLSetItemHosts({});
  h.sandbox.DSLSetGlows([]);
  h.drainScheduled();
  assert.deepStrictEqual(h.destroyed, [{ p: 10, immediate: true }]);
  assert.deepStrictEqual(h.released, [10]);
}

// 10. Exception in SetParticleControl during spawnGlowEffect destroys & releases every created particle.
{
  const h = createHarness();
  const created = [];
  h.sandbox.Particles.CreateParticle = () => {
    const id = 10 + created.length;
    created.push(id);
    return id;
  };
  h.sandbox.Particles.SetParticleControlEnt = () => { throw new Error("cp boom"); };
  h.inject("DSL_cpfail_");
  h.sandbox.DSLSetGlows([{
    npc: "npc_dota_hero_test",
    fx: "particles/bad_cp.vpcf",
    cps: [[1, "PATTACH_POINT_FOLLOW", "attach_hitloc"]],
    place: 0,
  }]);
  h.drainScheduled();
  h.drainScheduled();
  assert.ok(created.length >= 1, "expected at least one particle creation attempt");
  assert.deepStrictEqual(h.destroyed, created.map((p) => ({ p, immediate: true })));
  assert.deepStrictEqual(h.released, created);
}

// 11. Loop rebind re-wires PersonaSelector with the new session's IPC closure, and dashboard skips HudChat lookup.
{
  const h = createHarness();
  let hudChatLookups = 0;
  const origFind = h.root.FindChildTraverse.bind(h.root);
  h.root.FindChildTraverse = (id) => {
    if (id === "HudChat") hudChatLookups++;
    return origFind(id);
  };
  const page = makePanel({ paneltype: "DOTAHeroPageNewV2", classes: ["DashboardPage"], visible: true });
  const heroName = makePanel({ id: "HeroName" });
  heroName.addChild(makePanel({ classes: ["TitleExtraLarge"], text: "Test Hero" }));
  page.addChild(heroName);
  const sel = makePanel({ id: "PersonaSelector" });
  const pb = makePanel({ id: "PersonaInvisibleButton" });
  const db = makePanel({ id: "DefaultCosmeticGroupButton" });
  sel.addChild(pb);
  sel.addChild(db);
  page.addChild(sel);
  h.root.addChild(page);

  h.inject("DSL_old_");
  h.drainScheduled();
  assert.strictEqual(hudChatLookups, 0, "dashboard loop must not traverse for HudChat");

  h.sandbox.DSL_REBIND = "dash";
  h.inject("DSL_new_");
  h.messages.length = 0;
  pb._events.onactivate();
  assert.ok(h.messages.some((m) => m.startsWith("DSL_new_PICK ")), "rebound persona handler must use new IPC token");
}

// 12. Prismatic gem picker populates sorted choices even when V8 lacks ICU data (localeCompare throws).
{
  const h = createHarness();
  const { mgr } = buildItemDetailsPopup("PopupManager", "Sample Arcana", true);
  h.root.addChild(mgr);
  h.inject("DSL_noicu_");
  h.sandbox.DSLSetGems(
    [["UnusualRubiline", "D11FA1"], ["UnusualBlue", "0097CE"], ["UnusualGold", "CFAB31"]],
    {},
    [["Sample Arcana", "file://{images}/sample.png"]]
  );
  // Simulate Dota 2's V8 build where String.prototype.localeCompare exists but throws without icudtl.dat.
  vm.runInContext('String.prototype.localeCompare = function () { throw new Error("ICU not initialized"); };', h.sandbox);
  h.advanceTime(150);
  h.drainScheduled();

  const btn = h.root.FindChildTraverse("DSLGemButton");
  assert.ok(btn && btn.visible, "expected wired prismatic gem button");
  btn._events.onactivate();
  const choices = h.root.FindChildTraverse("Choices");
  assert.ok(choices && choices._children.length === 3, "expected 3 sorted prismatic colors");
  const labels = choices._children.map((c) => c._children[1]._children[0]._children[0].text);
  assert.deepStrictEqual(labels, ["Blue", "Gold", "Rubiline"]);
}

// 13. Overriding a real account prismatic gem updates the socket row name & icon and restores on extract.
{
  const h = createHarness();
  const { mgr, popup } = buildItemDetailsPopup("PopupManager", "Owned Arcana", true);
  const gemRow = popup.FindChildrenWithClassTraverse("GemContainer")[0];
  const iconBox = makePanel({ classes: ["GemIcon"] });
  const nativeImg = makePanel({ id: "GemIconImage", paneltype: "EconItemImage", visible: true });
  const gloss = makePanel({ id: "GemIconOverlay", paneltype: "Image", visible: true });
  iconBox.addChild(nativeImg);
  iconBox.addChild(gloss);
  gemRow.addChild(iconBox);
  const nameWrap = makePanel({ classes: ["GemName"] });
  const nameLbl = makePanel({ paneltype: "Label", text: "Dungeon Doom" });
  nameWrap.addChild(nameLbl);
  gemRow.addChild(nameWrap);
  h.root.addChild(mgr);

  h.inject("DSL_ownprism_");
  h.sandbox.DSLSetGems(
    [["UnusualBlossomRed", "D76092"], ["UnusualDungeonDoom", "7B68EE"]],
    {},
    [["Owned Arcana", "file://{images}/arcana.png"]]
  );
  h.advanceTime(150);
  h.drainScheduled();
  assert.strictEqual(nameLbl.text, "Dungeon Doom");
  assert.strictEqual(nativeImg.visible, true);

  // Pick Blossom Red from the prismatic popup -> row label & colored icon update immediately.
  h.root.FindChildTraverse("DSLGemButton")._events.onactivate();
  const choices = h.root.FindChildTraverse("Choices");
  const blossomRow = choices._children.find((c) => c._children[1]._children[0]._children[0].text === "Blossom Red");
  assert.ok(blossomRow, "expected Blossom Red option");
  const selectBtn = blossomRow._children[1]._children[1]._children[1];
  selectBtn._events.onactivate();
  h.drainScheduled();

  assert.strictEqual(nameLbl.text, "Blossom Red");
  assert.strictEqual(nativeImg.visible, false);
  const overlay = iconBox.FindChildTraverse("DSLPrismIconOverlay");
  assert.ok(overlay && overlay.visible, "expected prismatic color overlay visible");
  assert.strictEqual(overlay.FindChildTraverse("DSLPrismStone").style.washColor, "#D76092");

  // Extract gem restores original account gem label & native icon.
  h.root.FindChildTraverse("DSLExtractRareBtn")._events.onactivate();
  h.drainScheduled();
  assert.strictEqual(nameLbl.text, "Dungeon Doom");
  assert.strictEqual(nativeImg.visible, true);
  assert.strictEqual(overlay.visible, false);
}

console.log("All panorama_ui.js smoke tests passed!");
