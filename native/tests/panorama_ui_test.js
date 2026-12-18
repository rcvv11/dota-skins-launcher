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

  // Stale heartbeat (>2000ms freeze) starts seq 2 with a distinct token; old callbacks self-exit.
  const staleCallbacks = h.scheduled.splice(0, h.scheduled.length);
  h.advanceTime(2500);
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

console.log("All panorama_ui.js smoke tests passed!");
