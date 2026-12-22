(function (rootGlobal) {
  // === 1. Bootstrap, IPC & Loop Deduplication ===
  if (typeof rootGlobal.DSLTxt === "undefined") {
    rootGlobal.DSLTxt = {
      ethColor: "COLOR",
      ethColorDefault: "Default color",
      kinNone: "Remove gem",
      addGem: "ADD GEM",
      replaceGem: "REPLACE GEM",
      extractGem: "EXTRACT GEM"
    };
  }
  var ns = rootGlobal.__DSL || (rootGlobal.__DSL = {});
  var dslTxt = rootGlobal.DSLTxt || {};
  ns.txt = dslTxt;
  var dslIpc = (typeof rootGlobal.DSL_IPC === "string") ? rootGlobal.DSL_IPC : "";
  if (typeof rootGlobal.DSL_IPC !== "undefined") rootGlobal.DSL_IPC = "";
  var dslRebind = (typeof rootGlobal.DSL_REBIND === "string") ? rootGlobal.DSL_REBIND : "";
  if (typeof rootGlobal.DSL_REBIND !== "undefined") rootGlobal.DSL_REBIND = "";

  function getTxt() {
    return rootGlobal.DSLTxt || dslTxt;
  }
  function tryGet(fn, fallback) {
    try { return fn(); } catch (err) { return fallback; }
  }
  function DSLSend(cmd) {
    if (dslIpc) $.Msg(dslIpc + cmd);
  }

  var ctx = $.GetContextPanel();
  if (!ctx) return;
  var root = ctx;
  while (root.GetParent()) root = root.GetParent();

  // Deduplicate per panel tree (dashboard vs match HUD) using a monotonic sequence stored on root.
  var hb = parseFloat(root.GetAttributeString("dsl_hb", "0")) || 0;
  function detectLoopKind() {
    if (root.paneltype === "DOTADashboard" || /dashboard/i.test(root.id || "") || root.FindChildTraverse("DashboardCore")) return "dash";
    if (root.paneltype === "DOTAHud" || /hud/i.test(root.id || "")) return "hud";
    return root.FindChildrenWithClassTraverse("DashboardPage").length > 0 ? "dash" : "hud";
  }
  var loopKind = detectLoopKind();
  if (dslRebind && dslRebind !== loopKind) return;
  if (Date.now() - hb < 4500) {
    if (!dslIpc || !dslRebind) return;
  }

  var nextSeq = (parseInt(root.GetAttributeString("dsl_loop_seq", "0"), 10) || 0) + 1;
  var me = nextSeq + "_" + Date.now() + "_" + Math.floor(Math.random() * 1e9);
  root.SetAttributeString("dsl_loop_seq", String(nextSeq));
  root.SetAttributeString("dsl_loop", me);

  var retired = false;
  var lastMenu = null, lastPreGame = null;
  var lastHero = "", lastHeroWhy = "", lastPicked = "";
  var cachedHudChat = null;
  var cachedPopupMgr = null, cachedDashPopupMgr = null, cachedDashPages = null, dslDetailsTicked = 0;

  var glowList = [], glowFx = {};
  var itemHosts = {}, entityGems = {}, quickHeroes = {};
  var glowHostLogged = {}, pendingGlows = null;

  function currentLoop() {
    return tryGet(function () {
      return root.IsValid() && root.GetAttributeString("dsl_loop", "") === me;
    }, false);
  }
  function retireDashboardLoop() {
    if (retired) return;
    retired = true;
    lastMenu = false;
    pendingGlows = null;
    glowList = [];
    if (typeof DSLForgetGlows === "function") DSLForgetGlows(true);
  }
  function activeOrRetire() {
    if (currentLoop()) return true;
    if (loopKind === "dash") retireDashboardLoop();
    return false;
  }
  function scheduleCurrent(delay, callback) {
    $.Schedule(delay, function () { if (activeOrRetire()) callback(); });
  }

  // Release the prior dashboard's particles only after accepting the new loop.
  if (loopKind === "dash" && typeof ns.retireDashboard === "function") {
    ns.retireDashboard();
  }
  if (loopKind === "dash") {
    ns.retireDashboard = retireDashboardLoop;
  }

  // === 2. Shared Panel, Style & Field Utilities ===
  function applyStyle(panel, styles) {
    for (var k in styles) {
      if (Object.prototype.hasOwnProperty.call(styles, k)) panel.style[k] = styles[k];
    }
  }
  function DSLTrySetStyle(panel, prop, val) {
    if (!panel || !panel.IsValid()) return;
    try { panel.style[prop] = val; } catch (e) {}
  }
  function addClasses(panel, classes) {
    for (var i = 0; i < classes.length; i++) panel.AddClass(classes[i]);
  }
  function enableAncestors(panel, stopAt) {
    for (var p = panel; p && p !== stopAt; p = p.GetParent()) {
      if (!p.enabled) p.enabled = true;
    }
  }
  function toLowerMap(obj) {
    var out = {};
    for (var k in obj || {}) {
      if (Object.prototype.hasOwnProperty.call(obj, k)) out[String(k).toLowerCase()] = obj[k];
    }
    return out;
  }
  function lookupPick(store, names, fallback) {
    for (var i = 0; i < names.length; i++) {
      var k = names[i].toLowerCase();
      if (Object.prototype.hasOwnProperty.call(store.session, k)) return store.session[k];
    }
    for (var j = 0; j < names.length; j++) {
      var p = store.picks[names[j].toLowerCase()];
      if (p) return p;
    }
    return fallback;
  }
  function DSLSanitizeField(s) {
    return String(s || "").replace(/[\t\r\n|]/g, " ");
  }
  function DSLJoinFields(list) {
    return (list || []).map(DSLSanitizeField).join("\t");
  }
  function DSLLoc(tok, fallback) {
    var t = $.Localize(tok);
    return t && t.charAt(0) !== "#" ? t : fallback;
  }
  function refreshPopupManagers() {
    if (!cachedPopupMgr || !cachedPopupMgr.IsValid()) cachedPopupMgr = root.FindChildTraverse("PopupManager");
    if (!cachedDashPopupMgr || !cachedDashPopupMgr.IsValid()) cachedDashPopupMgr = root.FindChildTraverse("DashboardPopupManager");
  }
  function DSLTextInputActive(rootPanel) {
    try {
      if (loopKind === "hud") {
        if (!cachedHudChat || !cachedHudChat.IsValid()) cachedHudChat = rootPanel.FindChildTraverse("HudChat");
        if (cachedHudChat && cachedHudChat.visible && cachedHudChat.BHasClass("Active")) return true;
      }
      var focusedText = function (p) {
        if (!p || !p.IsValid() || !p.visible) return false;
        var own = p.BHasKeyFocus(), child = p.BHasDescendantKeyFocus();
        if (p.paneltype === "TextEntry" && (own || child)) return true;
        if (!child) return false;
        for (var i = 0; i < p.GetChildCount(); i++) if (focusedText(p.GetChild(i))) return true;
        return false;
      };
      return focusedText(rootPanel);
    } catch (e) { return false; }
  }
  // Persona / classic tab switch (hero page & strategy screen).
  function DSLPersonaSwitch(sel, nameOf) {
    if (!sel || !sel.IsValid()) return;
    var pb = sel.FindChildTraverse("PersonaInvisibleButton");
    var db = sel.FindChildTraverse("DefaultCosmeticGroupButton");
    var pc = sel.FindChildTraverse("PersonaCosmeticGroupButton");
    if (!pb || !db) return;
    if (!sel.BHasClass("HasUsablePersonas") && !pb.enabled) pb.enabled = true;
    if (pb.GetAttributeString("dsl_persona", "") === me) return;
    pb.SetAttributeString("dsl_persona", me);
    var send = function (on) {
      var name = DSLSanitizeField(nameOf());
      DSLSend("LOG persona " + (on ? "on" : "off") + " for " + name);
      DSLSend("PICK 0|@persona\t" + name + "\t" + (on ? "on" : "off"));
    };
    pb.SetPanelEvent("onactivate", function () { send(true); });
    if (pc) pc.SetPanelEvent("onactivate", function () { send(true); });
    db.SetPanelEvent("onactivate", function () { send(false); });
  }

  // === 3. Gem State & Picker Popups ===
  var DSLGems = ns.gems || (ns.gems = { colors: [], picks: {}, session: {}, icons: {} });
  var DSLSetGems = ns.setGems = function (colors, picks, items) {
    DSLGems.colors = colors || [];
    DSLGems.picks = toLowerMap(picks);
    DSLGems.icons = {};
    (items || []).forEach(function (it) {
      var n = (it[0] || "").toLowerCase();
      if (n) DSLGems.icons[n] = it[1] || "";
    });
    DSLGems.session = {};
  };
  var DSLEth = ns.eth || (ns.eth = { gems: [], picks: {}, session: {} });
  var DSLSetEthereals = ns.setEthereals = function (gems, picks) {
    DSLEth.gems = gems || [];
    DSLEth.picks = toLowerMap(picks);
    DSLEth.session = {};
  };
  var DSLKin = ns.kin || (ns.kin = { gems: {}, picks: {}, session: {} });
  var DSLSetKinetics = ns.setKinetics = function (gems, picks) {
    DSLKin.gems = toLowerMap(gems);
    DSLKin.picks = toLowerMap(picks);
    DSLKin.session = {};
  };

  function DSLGemName(name) {
    var t = $.Localize("#" + name);
    return t && t.charAt(0) !== "#" ? t : name.replace(/^Unusual/, "").replace(/([a-z])([A-Z])/g, "$1 $2");
  }
  function DSLPageItemNames(page) {
    var out = [];
    var add = function (t) {
      if (!t || t.charAt(0) === "#") return;
      if (out.indexOf(t) < 0) out.push(t);
    };
    var titles = page.FindChildrenWithClassTraverse("ItemName");
    for (var i = 0; i < titles.length; i++) if (titles[i].paneltype === "Label") add(titles[i].text);
    ["Name", "Title", "ItemName"].forEach(function (id) {
      var l = page.FindChildTraverse(id);
      if (l && l.paneltype === "Label") add(l.text);
    });
    return out;
  }
  function DSLGemPickOf(names) {
    return lookupPick(DSLGems, names, "");
  }
  function DSLEthPickOf(names) {
    return lookupPick(DSLEth, names, [0, ""]);
  }
  function DSLEthInfo(id) {
    if (!id) return null;
    for (var i = 0; i < DSLEth.gems.length; i++) if (DSLEth.gems[i][0] === id) return DSLEth.gems[i];
    return null;
  }
  function DSLKinHeroNpc(page) {
    var hi = page.FindChildTraverse("HeroIcon");
    var npc = hi ? String(hi.heroname || hi.heroName || hi.GetAttributeString("heroname", "") || "").toLowerCase() : "";
    if (npc && npc.indexOf("npc_dota_hero_") !== 0) npc = "npc_dota_hero_" + npc;
    return npc;
  }
  function DSLKinPicksOf(npc) {
    if (!npc) return [];
    if (Object.prototype.hasOwnProperty.call(DSLKin.session, npc)) return DSLKin.session[npc];
    return DSLKin.picks[npc] || [];
  }
  function DSLGemIsPrismatic(gem) {
    var types = gem.FindChildrenWithClassTraverse("GemType");
    var lab = types.length && types[0].GetChildCount() ? types[0].GetChild(0) : null;
    var text = lab && lab.text ? lab.text.toLowerCase() : "";
    if (!text) return false;
    var want = ($.Localize("#DOTA_WearableType_Prismatic_Gem") || "").toLowerCase();
    return (want && want.charAt(0) !== "#" && text.indexOf(want) >= 0) || text.indexOf("prismatic") >= 0 || text.indexOf("призмат") >= 0;
  }
  function DSLGemNameLabel(gem) {
    var names = gem.FindChildrenWithClassTraverse("GemName");
    if (!names.length) return null;
    for (var c = names[0].GetChildCount() - 1; c >= 0; c--) {
      var l = names[0].GetChild(c);
      if (l.paneltype === "Label" && l.id !== "GemCount") return l;
    }
    return null;
  }
  function DSLIconBox(parent) {
    var box = $.CreatePanel("Panel", parent, "");
    applyStyle(box, {
      width: "89px",
      height: "96px",
      margin: "6px",
      border: "2px solid black",
      backgroundColor: "black",
      boxShadow: "fill #000000aa 1px 0px 2px 2px",
      verticalAlign: "middle"
    });
    return box;
  }
  function DSLGemIcon(parent, hex) {
    var box = DSLIconBox(parent);
    var setting = $.CreatePanel("Image", box, "");
    setting.SetImage("s2r://panorama/images/econ/sockets/gem_color_png.vtex");
    var stone = $.CreatePanel("Image", box, "");
    stone.SetImage("s2r://panorama/images/econ/sockets/gem_color_mask_png.vtex");
    [setting, stone].forEach(function (img) {
      applyStyle(img, { width: "100%", height: "100%" });
      img.SetScaling("stretch-to-fit-preserve-aspect");
    });
    if (hex) stone.style.washColor = "#" + hex;
    else stone.style.saturation = "0";
    return box;
  }
  function DSLSocketIcon(parent, imagePath, hex) {
    var box = DSLIconBox(parent);
    var img = $.CreatePanel("Image", box, "");
    if (imagePath) {
      img.SetImage(imagePath);
      applyStyle(img, { width: "100%", height: "100%" });
      img.SetScaling("stretch-to-fit-preserve-aspect");
      if (hex) {
        var bar = $.CreatePanel("Panel", box, "");
        applyStyle(bar, { width: "100%", height: "4px", verticalAlign: "bottom", backgroundColor: "#" + hex });
      }
    } else {
      img.SetImage("s2r://panorama/images/control_icons/socket_empty_png.vtex");
      applyStyle(img, { width: "52px", height: "52px", horizontalAlign: "center", verticalAlign: "center", washColor: "#8a94a0" });
      img.SetScaling("stretch-to-fit-preserve-aspect");
    }
    return box;
  }
  function DSLPopupButton(parent, text, green, small) {
    var b = $.CreatePanel("Button", parent, "");
    var idle = green ? "gradient( linear, 0% 0%, 0% 100%, from( #03380a ), to( #3d9b3d ) )"
                     : "gradient( linear, 0% 0%, 0% 100%, from( #222222 ), to( #4B555D ) )";
    var hover = green ? "gradient( linear, 0% 0%, 0% 100%, from( #085c13 ), to( #49a349 ) )"
                      : "gradient( linear, 0% 0%, 0% 100%, from( #58636e ), to( #53626e ) )";
    applyStyle(b, {
      backgroundColor: idle,
      backgroundImage: "url('s2r://panorama/images/backgrounds/background_play_button_2x_png.vtex')",
      backgroundSize: "cover",
      border: green ? "1px solid #91EA4B40" : "1px solid #83838390",
      minWidth: small ? "0px" : "192px",
      padding: small ? "4px 10px 2px 10px" : "10px 30px 10px 30px",
      margin: small ? "0px" : "8px"
    });
    b.SetPanelEvent("onmouseover", function () { b.style.backgroundColor = hover; });
    b.SetPanelEvent("onmouseout", function () { b.style.backgroundColor = idle; });
    var l = $.CreatePanel("Label", b, "");
    l.text = text;
    applyStyle(l, {
      color: "white",
      fontSize: small ? "18px" : "20px",
      horizontalAlign: "center",
      textAlign: "center",
      verticalAlign: "middle",
      textTransform: "uppercase",
      textOverflow: "shrink",
      textShadow: "0px 0px 5px 3.0 #000000",
      fontWeight: "semi-bold",
      letterSpacing: "1px"
    });
    return b;
  }
  function DSLOpenGemPopup(rootPanel, headerIcon, showNote) {
    var old = rootPanel.FindChildTraverse("DSLGemPopup");
    if (old) old.DeleteAsync(0);
    var pop = $.CreatePanel("Panel", rootPanel, "DSLGemPopup");
    pop.hittest = true;
    applyStyle(pop, { zIndex: "2000", width: "100%", height: "100%", backgroundColor: "#000000b0" });
    pop.SetPanelEvent("onactivate", function () {});
    var close = function () { pop.DeleteAsync(0); };

    var box = $.CreatePanel("Panel", pop, "DSLGemPopupBox");
    box.hittest = true;
    box.SetPanelEvent("onactivate", function () {});
    applyStyle(box, {
      backgroundColor: "gradient( linear, 0% 0%, 0% 100%, from( #272d2eee ), to( #131617ee ) )",
      border: "1px solid #5e6869",
      padding: "32px 64px 32px 64px",
      minWidth: "450px",
      verticalAlign: "middle",
      horizontalAlign: "center",
      boxShadow: "black 0px 0px 8px 0px",
      flowChildren: "down"
    });
    var title = $.CreatePanel("Label", box, "");
    title.text = $.Localize("#DOTA_SelectGem_Title");
    applyStyle(title, { fontSize: "30px", fontWeight: "thin", color: "#afb4b4", marginBottom: "15px", horizontalAlign: "center" });
    if (headerIcon) {
      var header = $.CreatePanel("Image", box, "HeaderItemImage");
      header.SetImage(headerIcon);
      header.SetScaling("stretch-to-fit-preserve-aspect");
      applyStyle(header, { horizontalAlign: "center", height: "100px", width: "150px", marginBottom: "10px" });
    }
    if (showNote) {
      var desc = $.CreatePanel("Label", box, "Description");
      desc.text = $.Localize("#DOTA_SelectGem_Text");
      applyStyle(desc, { horizontalAlign: "center", textAlign: "center", maxWidth: "771px", fontSize: "20px", color: "#afb4b4" });
    }
    var list = $.CreatePanel("Panel", box, "Choices");
    applyStyle(list, {
      backgroundColor: "black",
      flowChildren: "right-wrap",
      width: "771px",
      overflow: "squish scroll",
      maxHeight: "450px",
      marginTop: "12px",
      borderLeft: "8px solid black",
      borderTop: "8px solid black",
      borderBottom: "8px solid black"
    });
    var row = $.CreatePanel("Panel", box, "");
    applyStyle(row, { flowChildren: "right", horizontalAlign: "center", marginTop: "25px", marginBottom: "20px" });
    var cancel = DSLPopupButton(row, $.Localize("#DOTA_Cancel"), false, false);
    cancel.SetPanelEvent("onactivate", close);
    return { list: list, close: close };
  }
  function DSLAddGemChoice(list, iconFn, label, subHtml, borderCol, onSelect) {
    var ch = $.CreatePanel("Panel", list, "");
    applyStyle(ch, { flowChildren: "right", width: "370px", marginRight: "8px", marginBottom: "8px", border: borderCol });
    iconFn(ch);
    var details = $.CreatePanel("Panel", ch, "");
    applyStyle(details, { flowChildren: "down", verticalAlign: "middle", marginLeft: "2px", height: "100%", width: "fill-parent-flow(1.0)" });
    var labels = $.CreatePanel("Panel", details, "");
    applyStyle(labels, { marginTop: "10px", marginRight: "8px", height: "fill-parent-flow(1.0)", flowChildren: "down" });
    var nm = $.CreatePanel("Label", labels, "");
    nm.text = label;
    applyStyle(nm, { fontSize: "20px", color: "white", maxHeight: "26px", textOverflow: "shrink" });
    if (subHtml !== null) {
      var ty = $.CreatePanel("Label", labels, "");
      ty.html = true;
      ty.text = subHtml;
    }
    var buttons = $.CreatePanel("Panel", details, "");
    applyStyle(buttons, { flowChildren: "right", margin: "0px 8px 8px 0px", width: "100%" });
    var space = $.CreatePanel("Panel", buttons, "");
    space.style.width = "fill-parent-flow(1.0)";
    var sel = DSLPopupButton(buttons, $.Localize("#DOTA_SelectGem_Action"), true, true);
    sel.SetPanelEvent("onactivate", onSelect);
  }
  function DSLSortedColors() {
    return DSLGems.colors.map(function (c) {
      return { key: c[0], hex: c[1], name: DSLGemName(c[0]) };
    }).sort(function (a, b) {
      var la = String(a.name || "").toLowerCase();
      var lb = String(b.name || "").toLowerCase();
      if (la !== lb) return la < lb ? -1 : 1;
      return a.name < b.name ? -1 : (a.name > b.name ? 1 : 0);
    });
  }
  function DSLGemMenu(rootPanel, names) {
    var icon = "";
    for (var k = 0; k < names.length && !icon; k++) icon = DSLGems.icons[names[k].toLowerCase()] || "";
    var dlg = DSLOpenGemPopup(rootPanel, icon, true);
    var cur = DSLGemPickOf(names);
    var colors = DSLSortedColors();
    var nameOf = $.Localize("#Econ_Socket_Color_Name");
    var add = function (key, hex, title) {
      DSLAddGemChoice(
        dlg.list,
        function (p) { DSLGemIcon(p, hex); },
        title,
        key ? ", <font color='#8847ff'>Mythical</font>" : "",
        key === cur ? "1px solid #ffffff40" : "1px solid #ffffff06",
        function () {
          DSLSend("PICK 0|@gem\t" + DSLSanitizeField(key || "-") + "\t" + DSLJoinFields(names));
          DSLSend("LOG gem " + (key || "-") + " for " + names.join(" / "));
          for (var n = 0; n < names.length; n++) DSLGems.session[names[n].toLowerCase()] = key;
          dlg.close();
          scheduleCurrent(0, function () { DSLGemTick(rootPanel); });
        }
      );
    };
    for (var i = 0; i < colors.length; i++) {
      var cn = colors[i].name;
      add(colors[i].key, colors[i].hex, nameOf && nameOf.charAt(0) !== "#" ? nameOf.replace("%s1", cn) : cn);
    }
  }
  function DSLEthMenu(rootPanel, names) {
    var dlg = DSLOpenGemPopup(rootPanel, "", true);
    var cur = DSLEthPickOf(names);
    var curId = cur[0] || 0;
    var curCol = cur[1] || "";
    var add = function (id, label, hex, colorable) {
      DSLAddGemChoice(
        dlg.list,
        function (p) { DSLSocketIcon(p, id ? "s2r://panorama/images/econ/sockets/gem_effect_png.vtex" : "", hex); },
        label,
        id ? ", <font color='#8650ac'>Unusual</font>" : "",
        id === curId ? "1px solid #88d4ff88" : "1px solid #ffffff06",
        function () {
          DSLSend("PICK 0|@eth\t" + (id ? String(id) : "-") + "\t" + DSLJoinFields(names));
          DSLSend("LOG eth " + (id ? String(id) : "-") + " for " + names.join(" / "));
          var next = id ? [id, colorable ? curCol : ""] : [0, ""];
          for (var n = 0; n < names.length; n++) DSLEth.session[names[n].toLowerCase()] = next;
          DSLClearGlows();
          dlg.close();
          scheduleCurrent(0, function () { DSLGemTick(rootPanel); });
        }
      );
    };
    for (var i = 0; i < DSLEth.gems.length; i++) {
      var g = DSLEth.gems[i];
      add(g[0], g[1], g[2], g[3]);
    }
  }
  function DSLEthColorMenu(rootPanel, names) {
    var dlg = DSLOpenGemPopup(rootPanel, "", false);
    var cur = DSLEthPickOf(names);
    var curId = cur[0] || 0;
    var curCol = cur[1] || "";
    var colors = DSLSortedColors();
    var add = function (key, hex, label) {
      DSLAddGemChoice(
        dlg.list,
        function (p) { DSLGemIcon(p, hex); },
        label,
        null,
        key === curCol ? "1px solid #ffffff40" : "1px solid #ffffff06",
        function () {
          DSLSend("PICK 0|@ethcol\t" + DSLSanitizeField(key || "-") + "\t" + DSLJoinFields(names));
          for (var n = 0; n < names.length; n++) DSLEth.session[names[n].toLowerCase()] = [curId, key];
          DSLClearGlows();
          dlg.close();
          scheduleCurrent(0, function () { DSLGemTick(rootPanel); });
        }
      );
    };
    add("", "", getTxt().ethColorDefault || "Default");
    for (var i = 0; i < colors.length; i++) add(colors[i].key, colors[i].hex, colors[i].name);
  }
  function DSLKinMenu(rootPanel, npc, names, replaceId) {
    var dlg = DSLOpenGemPopup(rootPanel, "", true);
    var curList = DSLKinPicksOf(npc).slice();
    var gems = DSLKin.gems[npc] || [];
    var add = function (id, label) {
      var isActive = id > 0 && curList.indexOf(id) >= 0;
      DSLAddGemChoice(
        dlg.list,
        function (p) { DSLSocketIcon(p, id > 0 ? "s2r://panorama/images/econ/sockets/gem_animation_png.vtex" : "", ""); },
        label,
        id > 0 ? ", <font color='#4b69ff'>Rare</font>" : "",
        (id > 0 && id === replaceId) || isActive ? "1px solid #88d4ff88" : "1px solid #ffffff06",
        function () {
          var next = curList.slice();
          var op = "";
          if (id === 0) {
            op = "-" + replaceId;
            next = next.filter(function (x) { return x !== replaceId; });
          } else if (replaceId > 0) {
            op = replaceId + ":" + id;
            next = next.filter(function (x) { return x !== replaceId && x !== id; });
            next.push(id);
          } else {
            op = "+" + id;
            if (next.indexOf(id) < 0) next.push(id);
          }
          DSLSend("PICK 0|@kin\t" + op + "\t" + DSLSanitizeField(npc) + "\t" + DSLJoinFields(names));
          DSLSend("LOG kin " + op + " (" + npc + ") for " + names.join(" / "));
          DSLKin.session[npc] = next;
          dlg.close();
        }
      );
    };
    if (replaceId > 0) add(0, getTxt().kinNone || "Remove gem");
    for (var i = 0; i < gems.length; i++) {
      if (replaceId === 0 && curList.indexOf(gems[i][0]) >= 0) continue;
      add(gems[i][0], gems[i][1]);
    }
  }

  // === 4. Item Details Socket Wiring & Badges ===
  var DSL_NATIVE_SOCK_BTNS = ["ResetGem", "ExtractGemShort", "ExtractGem", "AddGem", "ReplaceGem"];

  function setNativeSocketButtonsVisible(controls, show) {
    var toggle = function (b) {
      if (!b) return;
      if (show) {
        if (b.GetAttributeString("dsl_hidden", "") === "1") {
          b.SetAttributeString("dsl_hidden", "");
          b.visible = true;
        }
      } else if (b.visible) {
        b.SetAttributeString("dsl_hidden", "1");
        b.visible = false;
      }
    };
    for (var i = 0; i < DSL_NATIVE_SOCK_BTNS.length; i++) toggle(controls.FindChildTraverse(DSL_NATIVE_SOCK_BTNS[i]));
    var unavail = controls.FindChildrenWithClassTraverse("UnavailableButton");
    for (var u = 0; u < unavail.length; u++) toggle(unavail[u]);
  }
  function DSLResetEthLayout(gem, controls, btn) {
    if (!controls || !controls.IsValid()) return;
    if (controls.GetAttributeString("dsl_eth_layout", "") !== "1") return;
    controls.SetAttributeString("dsl_eth_layout", "");
    DSLTrySetStyle(controls, "flowChildren", null);
    DSLTrySetStyle(controls, "height", null);
    DSLTrySetStyle(controls, "align", null);
    DSLTrySetStyle(gem, "height", null);
    DSLTrySetStyle(btn, "align", null);
  }
  function DSLRestoreSocketControls(gem) {
    var controls = gem.FindChildrenWithClassTraverse("GemControls")[0];
    if (!controls || !controls.IsValid()) return;
    var ours = controls.FindChildTraverse("DSLGemButton");
    if (ours && ours.visible) ours.visible = false;
    var cbtn = controls.FindChildTraverse("DSLEthColorBtn");
    if (cbtn && cbtn.visible) cbtn.visible = false;
    DSLResetEthLayout(gem, controls, ours);
    setNativeSocketButtonsVisible(controls, true);
  }
  function DSLWireSocketControls(gem, labelText, keepEthColor, page) {
    var controls = gem.FindChildrenWithClassTraverse("GemControls")[0];
    if (!controls || !controls.IsValid()) return null;
    setNativeSocketButtonsVisible(controls, false);
    var ours = controls.FindChildTraverse("DSLGemButton");
    if (!ours) {
      ours = $.CreatePanel("Button", controls, "DSLGemButton");
      addClasses(ours, ["ButtonBevel", "ButtonPrimary", "Blue", "ModCharge"]);
      var l = $.CreatePanel("Label", ours, "DSLGemButtonLabel");
      l.style.horizontalAlign = "center";
    }
    if (!keepEthColor) {
      var cbtn = controls.FindChildTraverse("DSLEthColorBtn");
      if (cbtn && cbtn.visible) cbtn.visible = false;
      DSLResetEthLayout(gem, controls, ours);
    }
    var lbl = ours.FindChildTraverse("DSLGemButtonLabel");
    if (lbl && lbl.text !== labelText) lbl.text = labelText;
    if (!ours.visible) ours.visible = true;
    enableAncestors(ours, page || gem.GetParent());
    return controls;
  }
  function DSLHideFooter(section) {
    if (!section || !section.IsValid()) return;
    var footers = section.FindChildrenWithClassTraverse("EditSectionFooter");
    for (var f = 0; f < footers.length; f++) {
      if (footers[f].visible) footers[f].visible = false;
    }
  }
  function DSLShowNativeGemBadges(page) {
    if (!page || !page.IsValid()) return;
    var apply = function (list, marginVal) {
      for (var i = 0; i < list.length; i++) {
        var t = list[i];
        if (!t || !t.IsValid() || !t.visible) continue;
        var box = t.FindChildrenWithClassTraverse("AttributeIconContainer")[0];
        if (!box || !box.IsValid()) continue;
        var hasGem = t.BHasClass("HasRareGems") || t.BHasClass("HasGems");
        if (hasGem) {
          if (box.GetAttributeString("dsl_gem_vis", "") !== "1") {
            box.SetAttributeString("dsl_gem_vis", "1");
            box.style.visibility = "visible";
            box.style.margin = marginVal;
            var empty = box.FindChildrenWithClassTraverse("EmptySocketIcon")[0];
            if (empty && empty.IsValid()) empty.style.visibility = "collapse";
          }
        } else if (box.GetAttributeString("dsl_gem_vis", "") === "1") {
          box.SetAttributeString("dsl_gem_vis", "");
          DSLTrySetStyle(box, "visibility", null);
          DSLTrySetStyle(box, "marginTop", null);
          DSLTrySetStyle(box, "marginRight", null);
          DSLTrySetStyle(box, "marginBottom", null);
          DSLTrySetStyle(box, "marginLeft", null);
        }
      }
    };
    apply(page.FindChildrenWithClassTraverse("HideAttributeIcons"), "0px 0px 4px 3px");
    apply(page.FindChildrenWithClassTraverse("IsPortrait"), "3px 0px 0px 3px");
  }

  function findDetailsPage(gem) {
    var page = gem;
    for (var up = 0; page && up < 14 && page.id !== "Body" && page.id !== "ItemEditBackground" && !page.BHasClass("SubpageRoot"); up++) {
      page = page.GetParent();
    }
    return (page && page.IsValid()) ? page : null;
  }
  function syncEthColorButton(rootPanel, gem, eControls, ebtn, names, key, isEmpty, epick, einfo, txt) {
    var showCol = !!(!isEmpty && einfo && einfo[3] && DSLGems.colors.length);
    var cbtn = eControls.FindChildTraverse("DSLEthColorBtn");
    if (showCol) {
      eControls.SetAttributeString("dsl_eth_layout", "1");
      applyStyle(eControls, { flowChildren: "down", height: "fit-children", verticalAlign: "center" });
      gem.style.height = "fit-children";
      if (ebtn) ebtn.style.horizontalAlign = "right";
    } else {
      DSLResetEthLayout(gem, eControls, ebtn);
    }
    if (showCol && !cbtn) {
      cbtn = $.CreatePanel("Button", eControls, "DSLEthColorBtn");
      addClasses(cbtn, ["ButtonBevel", "ButtonPrimary", "DarkGrey", "ModCharge"]);
      applyStyle(cbtn, { horizontalAlign: "right", margin: "0px 0px 8px 0px" });
      var inner = $.CreatePanel("Panel", cbtn, "");
      applyStyle(inner, { flowChildren: "right", horizontalAlign: "center", verticalAlign: "center" });
      var cdot = $.CreatePanel("Panel", inner, "DSLEthColorDot");
      applyStyle(cdot, {
        width: "14px",
        height: "14px",
        verticalAlign: "center",
        marginRight: "8px",
        borderRadius: "2px",
        border: "1px solid #ffffff44"
      });
      var cl = $.CreatePanel("Label", inner, "");
      cl.text = txt.ethColor || "COLOR";
      cl.style.verticalAlign = "center";
      if (ebtn) eControls.MoveChildBefore(cbtn, ebtn);
    }
    if (!cbtn) return;
    if (cbtn.visible !== showCol) cbtn.visible = showCol;
    if (!showCol) return;

    if (ebtn) {
      var needsMove = true;
      for (var ci = 0; ci + 1 < eControls.GetChildCount(); ci++) {
        if (eControls.GetChild(ci) === cbtn && eControls.GetChild(ci + 1) === ebtn) { needsMove = false; break; }
      }
      if (needsMove) eControls.MoveChildBefore(cbtn, ebtn);
    }
    var ethItemSig = me + "|" + key;
    if (cbtn.GetAttributeString("dsl_eth_item", "") !== ethItemSig) {
      cbtn.SetAttributeString("dsl_eth_item", ethItemSig);
      var itemNames = names.slice();
      cbtn.SetPanelEvent("onactivate", function () {
        try { DSLEthColorMenu(rootPanel, itemNames); } catch (err) { DSLSend("LOG eth color menu error " + err); }
      });
    }
    var hex = einfo[2] || "88d4ff";
    if (epick[1]) {
      for (var c = 0; c < DSLGems.colors.length; c++) {
        if (DSLGems.colors[c][0].toLowerCase() === epick[1].toLowerCase()) { hex = DSLGems.colors[c][1]; break; }
      }
    }
    var dot = cbtn.FindChildTraverse("DSLEthColorDot");
    if (dot && dot.GetAttributeString("dsl_hex", "") !== hex) {
      dot.SetAttributeString("dsl_hex", hex);
      dot.style.backgroundColor = "#" + hex;
    }
  }
  function findPrismaticColorHex(colorKey) {
    if (!colorKey) return "";
    var low = colorKey.toLowerCase();
    for (var i = 0; i < DSLGems.colors.length; i++) {
      if (DSLGems.colors[i][0].toLowerCase() === low) return DSLGems.colors[i][1] || "";
    }
    return "";
  }
  function syncPrismaticDisplay(gem, key, isEmpty, pick) {
    if (gem.GetAttributeString("dsl_prism_item", "") !== key) {
      gem.SetAttributeString("dsl_prism_item", key);
      gem.SetAttributeString("dsl_orig_prism_name", "");
      gem.SetAttributeString("dsl_prism_overridden", "");
    }
    var nl = DSLGemNameLabel(gem);
    var iconHost = gem.FindChildrenWithClassTraverse("GemIcon")[0];
    var nativeImg = iconHost ? iconHost.FindChildTraverse("GemIconImage") : null;
    var overlay = iconHost ? iconHost.FindChildTraverse("DSLPrismIconOverlay") : null;
    if (!isEmpty && pick) {
      var wantName = DSLGemName(pick);
      if (nl && nl.text !== wantName) {
        if (gem.GetAttributeString("dsl_prism_overridden", "") !== "1") {
          gem.SetAttributeString("dsl_orig_prism_name", nl.text || "");
          gem.SetAttributeString("dsl_prism_overridden", "1");
        }
        nl.text = wantName;
      }
      var hex = findPrismaticColorHex(pick);
      if (iconHost && hex) {
        if (!overlay) {
          overlay = $.CreatePanel("Panel", iconHost, "DSLPrismIconOverlay");
          applyStyle(overlay, { width: "100%", height: "100%" });
          var setting = $.CreatePanel("Image", overlay, "DSLPrismSetting");
          setting.SetImage("s2r://panorama/images/econ/sockets/gem_color_png.vtex");
          var stone = $.CreatePanel("Image", overlay, "DSLPrismStone");
          stone.SetImage("s2r://panorama/images/econ/sockets/gem_color_mask_png.vtex");
          [setting, stone].forEach(function (img) {
            applyStyle(img, { width: "100%", height: "100%" });
            img.SetScaling("stretch-to-cover-preserve-aspect");
          });
          var gloss = iconHost.FindChildTraverse("GemIconOverlay");
          if (gloss && gloss.IsValid()) iconHost.MoveChildBefore(overlay, gloss);
        }
        var stoneImg = overlay.FindChildTraverse("DSLPrismStone");
        if (stoneImg && overlay.GetAttributeString("dsl_hex", "") !== hex) {
          overlay.SetAttributeString("dsl_hex", hex);
          stoneImg.style.washColor = "#" + hex;
        }
        if (!overlay.visible) overlay.visible = true;
        if (nativeImg && nativeImg.visible) {
          nativeImg.SetAttributeString("dsl_hidden", "1");
          nativeImg.visible = false;
        }
      }
    } else {
      if (gem.GetAttributeString("dsl_prism_overridden", "") === "1") {
        var origName = gem.GetAttributeString("dsl_orig_prism_name", "");
        if (!isEmpty && nl && origName) nl.text = origName;
        gem.SetAttributeString("dsl_prism_overridden", "");
        gem.SetAttributeString("dsl_orig_prism_name", "");
      }
      if (overlay && overlay.visible) overlay.visible = false;
      if (nativeImg && nativeImg.GetAttributeString("dsl_hidden", "") === "1") {
        nativeImg.SetAttributeString("dsl_hidden", "");
        nativeImg.visible = true;
      }
    }
  }
  function syncEtherealDisplay(gem, key, isEmpty, einfo) {
    if (gem.GetAttributeString("dsl_eth_name_item", "") !== key) {
      gem.SetAttributeString("dsl_eth_name_item", key);
      gem.SetAttributeString("dsl_orig_eth_name", "");
      gem.SetAttributeString("dsl_eth_overridden", "");
    }
    var enl = DSLGemNameLabel(gem);
    if (!enl) return;
    if (!isEmpty && einfo && einfo[1]) {
      if (enl.text !== einfo[1]) {
        if (gem.GetAttributeString("dsl_eth_overridden", "") !== "1") {
          gem.SetAttributeString("dsl_orig_eth_name", enl.text || "");
          gem.SetAttributeString("dsl_eth_overridden", "1");
        }
        enl.text = einfo[1];
      }
    } else if (gem.GetAttributeString("dsl_eth_overridden", "") === "1") {
      var orig = gem.GetAttributeString("dsl_orig_eth_name", "");
      if (!isEmpty && orig && orig.charAt(0) !== "#") enl.text = orig;
      gem.SetAttributeString("dsl_eth_overridden", "");
      gem.SetAttributeString("dsl_orig_eth_name", "");
    }
  }
  function wirePrismaticSocket(rootPanel, gem, page, names, key, isEmpty, labels, markPage) {
    if (!DSLGems.colors.length) {
      syncPrismaticDisplay(gem, key, isEmpty, "");
      DSLRestoreSocketControls(gem);
      return;
    }
    var pinfo = markPage(page, names);
    var pick = DSLGemPickOf(names);
    if (!isEmpty || pick) pinfo.hasPrism = true;
    syncPrismaticDisplay(gem, key, isEmpty, pick);
    var sig = me + "|prism|" + (isEmpty ? "0" : "1") + "|" + key;
    var controls = DSLWireSocketControls(gem, isEmpty ? labels.add : labels.replace, false, page);
    var btn = controls ? controls.FindChildTraverse("DSLGemButton") : null;
    if (btn && btn.GetAttributeString("dsl_sock_sig", "") !== sig) {
      btn.SetAttributeString("dsl_sock_sig", sig);
      var itemNames = names.slice();
      btn.SetPanelEvent("onactivate", function () {
        try { DSLGemMenu(rootPanel, itemNames); } catch (err) { DSLSend("LOG gem menu error " + err); }
      });
    }
  }
  function wireEtherealSocket(rootPanel, gem, page, names, key, isEmpty, labels, txt, markPage) {
    if (!DSLEth.gems.length) {
      syncEtherealDisplay(gem, key, isEmpty, null);
      DSLRestoreSocketControls(gem);
      return;
    }
    var einfoPage = markPage(page, names);
    var epick = DSLEthPickOf(names);
    if (!isEmpty || epick[0] > 0) einfoPage.hasEth = true;
    var einfo = DSLEthInfo(epick[0]);
    var esig = me + "|eth|" + (isEmpty ? "0" : "1") + "|" + epick[0] + "|" + epick[1] + "|" + key;
    var eControls = DSLWireSocketControls(gem, isEmpty ? labels.add : labels.replace, true, page);
    var ebtn = eControls ? eControls.FindChildTraverse("DSLGemButton") : null;
    if (ebtn && ebtn.GetAttributeString("dsl_sock_sig", "") !== esig) {
      ebtn.SetAttributeString("dsl_sock_sig", esig);
      var itemNames = names.slice();
      ebtn.SetPanelEvent("onactivate", function () {
        try { DSLEthMenu(rootPanel, itemNames); } catch (err) { DSLSend("LOG eth menu error " + err); }
      });
    }
    if (eControls) {
      syncEthColorButton(rootPanel, gem, eControls, ebtn, names, key, isEmpty, epick, einfo, txt);
    }
    syncEtherealDisplay(gem, key, isEmpty, einfo);
  }
  function wireKineticSocket(rootPanel, gem, page, names, key, isEmpty, labels, kinIdxByPage, markPage) {
    var npc = DSLKinHeroNpc(page);
    var heroKins = npc ? (DSLKin.gems[npc] || []) : [];
    if (!heroKins.length) {
      DSLRestoreSocketControls(gem);
      return;
    }
    markPage(page, names);
    var kinId = 0;
    if (!isEmpty) {
      var nl = DSLGemNameLabel(gem);
      var labelLow = nl && nl.text ? nl.text.trim().toLowerCase() : "";
      for (var kg = 0; kg < heroKins.length; kg++) {
        if (heroKins[kg][1].toLowerCase() === labelLow) { kinId = heroKins[kg][0]; break; }
      }
      var pkey = page.id + "|" + key;
      var kIdx = kinIdxByPage[pkey] || 0;
      kinIdxByPage[pkey] = kIdx + 1;
      if (!kinId) {
        var activeKins = DSLKinPicksOf(npc);
        if (kIdx < activeKins.length) kinId = activeKins[kIdx];
      }
    }
    var ksig = me + "|kin|" + npc + "|" + kinId + "|" + (isEmpty ? "0" : "1") + "|" + key;
    var kControls = DSLWireSocketControls(gem, isEmpty ? labels.add : (kinId > 0 ? labels.extract : labels.replace), false, page);
    var kbtn = kControls ? kControls.FindChildTraverse("DSLGemButton") : null;
    if (kbtn && kbtn.GetAttributeString("dsl_sock_sig", "") !== ksig) {
      kbtn.SetAttributeString("dsl_sock_sig", ksig);
      var itemNames = names.slice();
      if (!isEmpty && kinId > 0) {
        kbtn.SetPanelEvent("onactivate", function () {
          var next = DSLKinPicksOf(npc).filter(function (x) { return x !== kinId; });
          DSLSend("PICK 0|@kin\t-" + kinId + "\t" + DSLSanitizeField(npc) + "\t" + DSLJoinFields(itemNames));
          DSLSend("LOG kin -" + kinId + " (" + npc + ") for " + itemNames.join(" / "));
          DSLKin.session[npc] = next;
        });
      } else {
        kbtn.SetPanelEvent("onactivate", function () {
          try { DSLKinMenu(rootPanel, npc, itemNames, kinId); } catch (err) { DSLSend("LOG kin menu error " + err); }
        });
      }
    }
  }
  function syncDetailsFooters(pg, info, extText) {
    var rarePanel = pg.FindChildTraverse("RareSocketPanel");
    if (rarePanel && rarePanel.IsValid()) {
      var rFooter = rarePanel.FindChildrenWithClassTraverse("EditSectionFooter")[0];
      if (rFooter && rFooter.IsValid()) {
        var hasRare = info.hasEth || info.hasPrism;
        if (hasRare) rFooter.RemoveClass("Hidden");
        rFooter.style.visibility = hasRare ? "visible" : "collapse";
        if (rFooter.visible !== hasRare) rFooter.visible = hasRare;
        if (hasRare) {
          for (var rc = 0; rc < rFooter.GetChildCount(); rc++) {
            var rch = rFooter.GetChild(rc);
            if (rch && rch.IsValid() && rch.id !== "DSLExtractRareBtn" && rch.visible) rch.visible = false;
          }
          var extBtn = rFooter.FindChildTraverse("DSLExtractRareBtn");
          if (!extBtn) {
            extBtn = $.CreatePanel("Button", rFooter, "DSLExtractRareBtn");
            addClasses(extBtn, ["ButtonBevel", "ButtonPrimary", "Blue"]);
            extBtn.style.horizontalAlign = "right";
            var el = $.CreatePanel("Label", extBtn, "DSLExtractRareLabel");
            el.style.horizontalAlign = "center";
          }
          var elbl = extBtn.FindChildTraverse("DSLExtractRareLabel");
          if (elbl && elbl.text !== extText) elbl.text = extText;
          if (!extBtn.visible) extBtn.visible = true;
          enableAncestors(extBtn, rarePanel.GetParent());
          var rsig = me + "|" + (info.hasEth ? "1" : "0") + "|" + (info.hasPrism ? "1" : "0") + "|" + info.names.join("\t");
          if (extBtn.GetAttributeString("dsl_rare_ext", "") !== rsig) {
            extBtn.SetAttributeString("dsl_rare_ext", rsig);
            var itemNames = info.names.slice();
            var doEth = info.hasEth;
            var doPrism = info.hasPrism;
            extBtn.SetPanelEvent("onactivate", function () {
              if (doEth) {
                DSLSend("PICK 0|@eth\t-\t" + DSLJoinFields(itemNames));
                DSLSend("LOG eth - for " + itemNames.join(" / "));
                for (var i = 0; i < itemNames.length; i++) DSLEth.session[itemNames[i].toLowerCase()] = [0, ""];
                DSLClearGlows();
              }
              if (doPrism) {
                DSLSend("PICK 0|@gem\t-\t" + DSLJoinFields(itemNames));
                DSLSend("LOG gem - for " + itemNames.join(" / "));
                for (var j = 0; j < itemNames.length; j++) DSLGems.session[itemNames[j].toLowerCase()] = "";
              }
              scheduleCurrent(0, function () { DSLGemTick(root); });
            });
          }
        }
      }
    }
    var sockPanel = pg.FindChildTraverse("SocketPanel");
    if (sockPanel && sockPanel.IsValid()) {
      DSLHideFooter(sockPanel);
      var sockList = sockPanel.FindChildTraverse("SocketList");
      var hasCommonRows = false;
      if (sockList && sockList.IsValid()) {
        for (var sc = 0; sc < sockList.GetChildCount(); sc++) {
          var ch = sockList.GetChild(sc);
          if (ch && ch.IsValid() && ch.visible) { hasCommonRows = true; break; }
        }
      }
      var pNpc = DSLKinHeroNpc(pg);
      var hasHeroKins = !!(pNpc && DSLKin.gems[pNpc] && DSLKin.gems[pNpc].length);
      var wantSockPanel = hasCommonRows || hasHeroKins;
      if (sockPanel.visible !== wantSockPanel) sockPanel.visible = wantSockPanel;
    }
  }
  // Bind native DOTAOwnedItemDetailsPage GemContainer rows to our gem pickers.
  function DSLGemTick(rootPanel, scope) {
    var gems = (scope || rootPanel).FindChildrenWithClassTraverse("GemContainer");
    if (!gems.length) return false;
    var txt = getTxt();
    var labels = {
      add: DSLLoc("#DOTA_econ_item_details_add_gem", txt.addGem || "ADD GEM"),
      replace: DSLLoc("#DOTA_econ_item_details_replace_gem", txt.replaceGem || "REPLACE GEM"),
      extract: DSLLoc("#DOTA_econ_item_details_extract_gem", txt.extractGem || "EXTRACT GEM")
    };
    var kinIdxByPage = {};
    var touchedPages = [];
    var pageInfo = [];
    var markPage = function (p, names) {
      var idx = touchedPages.indexOf(p);
      if (idx < 0) {
        idx = touchedPages.length;
        touchedPages.push(p);
        pageInfo.push({ names: names, hasEth: false, hasPrism: false });
      }
      return pageInfo[idx];
    };
    for (var i = 0; i < gems.length; i++) {
      var gem = gems[i];
      if (!gem || !gem.IsValid() || !gem.visible) continue;
      var page = findDetailsPage(gem);
      if (!page) continue;
      var names = DSLPageItemNames(page);
      if (!names.length) continue;
      var isRare = gem.BHasClass("RareGemSocket");
      var isEmpty = gem.BHasClass("EmptySocket");
      var key = names.join("\t");
      if (isRare && DSLGemIsPrismatic(gem)) {
        wirePrismaticSocket(rootPanel, gem, page, names, key, isEmpty, labels, markPage);
      } else if (isRare) {
        wireEtherealSocket(rootPanel, gem, page, names, key, isEmpty, labels, txt, markPage);
      } else {
        wireKineticSocket(rootPanel, gem, page, names, key, isEmpty, labels, kinIdxByPage, markPage);
      }
    }
    for (var p = 0; p < touchedPages.length; p++) {
      syncDetailsFooters(touchedPages[p], pageInfo[p], labels.extract);
    }
    return true;
  }

  // === 5. Menu Item Glows ===
  function scheduleMenuGlows() {
    if (lastMenu && loopKind === "dash" && glowList.length) {
      scheduleCurrent(0, function () { if (lastMenu) DSLGlowTick(); });
    }
  }
  var DSLSetItemHosts = ns.setItemHosts = function (m) {
    itemHosts = m || {};
    scheduleMenuGlows();
  };
  var DSLSetEntityGems = ns.setEntityGems = function (m) {
    entityGems = m || {};
    scheduleMenuGlows();
  };
  var DSLSetQuickHeroes = ns.setQuickHeroes = function (heroes) {
    var had = Object.keys(quickHeroes).length > 0;
    quickHeroes = heroes || {};
    if (had && lastMenu && loopKind === "dash") {
      scheduleCurrent(0, function () {
        if (!lastMenu) return;
        DSLGlowTick();
        scheduleCurrent(0.05, function () { if (lastMenu) DSLGlowTick(); });
      });
    }
  };
  function hostOf(gl, ent) {
    var l = gl.item ? itemHosts[gl.item] : null;
    for (var i = 0; l && i < l.length; i++) {
      if ((l[i][0] === ent || l[i][2] === ent || l[i][3] === ent) && Entities.IsValidEntity(l[i][0])) return l[i];
    }
    return null;
  }
  function dropGlow(k, forceDestroy) {
    var g = glowFx[k];
    delete glowFx[k];
    if (!g || typeof Particles === "undefined" || typeof g.p !== "number" || g.p < 0) return;
    var shouldDestroy = !!forceDestroy;
    if (!shouldDestroy && typeof Entities !== "undefined") {
      shouldDestroy = tryGet(function () { return Entities.IsValidEntity(g.ent); }, false);
    }
    if (shouldDestroy) {
      tryGet(function () { Particles.DestroyParticleEffect(g.p, true); });
      tryGet(function () { Particles.ReleaseParticleIndex(g.p); });
    }
  }
  var DSLClearGlows = ns.clearGlows = function () {
    var keys = Object.keys(glowFx);
    for (var i = 0; i < keys.length; i++) dropGlow(keys[i], false);
    glowFx = {};
  };
  function DSLForgetGlows(leavingMenu) {
    var keys = Object.keys(glowFx);
    for (var i = 0; i < keys.length; i++) {
      if (leavingMenu) dropGlow(keys[i], true);
      else delete glowFx[keys[i]];
    }
    glowFx = {};
    if (leavingMenu) {
      // C++ OnParticlesMenuChanged resets its sent cache, so returning to menu resends fresh hosts.
      itemHosts = {};
      entityGems = {};
    }
  }
  var DSLSetGlows = ns.setGlows = function (list) {
    pendingGlows = list || [];
    if (lastMenu && loopKind === "dash") {
      scheduleCurrent(0, function () {
        if (!lastMenu) return;
        DSLGlowTick();
        scheduleCurrent(0.03, function () { if (lastMenu) DSLGlowTick(); });
      });
    }
  };
  function isGlowActiveForNpc(gl) {
    if (quickHeroes[gl.npc] || gl.place === 2) return false;
    if (rootGlobal.DSLDressed && rootGlobal.DSLDressed[gl.npc] && gl.place !== 3) return false;
    return true;
  }
  function collectGlowTargets() {
    var wanted = {};
    for (var g0 = 0; g0 < glowList.length; g0++) {
      if (isGlowActiveForNpc(glowList[g0])) wanted[glowList[g0].npc] = true;
    }
    var targets = [];
    var ents = Entities.GetAllEntities();
    for (var i = 0; i < ents.length; i++) {
      if (!Entities.IsValidEntity(ents[i])) continue;
      var nm = tryGet(function () { return Entities.GetUnitName(ents[i]); }, "");
      if (nm && wanted[nm]) targets.push([ents[i], nm]);
    }
    return targets;
  }
  function spawnGlowEffect(gl, ent, host, on, fx, gc, gemKey, key) {
    var initAttach = ParticleAttachment_t.PATTACH_CUSTOMORIGIN;
    var cp0Native = false;
    if (gl.place === 3 && gl.cps.length) {
      var c0 = gl.cps[0];
      var c0Att = "" + c0[2];
      var c0OnSelf = c0Att.charAt(0) !== "^";
      var c0Clean = c0OnSelf ? c0Att : c0Att.substring(1);
      if (c0[0] === 0 && c0OnSelf && !c0Clean &&
          (c0[1] === "PATTACH_ABSORIGIN_FOLLOW" || c0[1] === "PATTACH_RENDERORIGIN_FOLLOW" || c0[1] === "PATTACH_ROOTBONE_FOLLOW") &&
          ParticleAttachment_t[c0[1]] !== undefined) {
        initAttach = ParticleAttachment_t[c0[1]];
        cp0Native = true;
      }
    }
    var p = tryGet(function () { return Particles.CreateParticle(fx, initAttach, on); }, -1);
    if (typeof p !== "number" || p < 0) return;
    try {
      var hasExplicitColor = false;
      for (var c = 0; c < gl.cps.length; c++) {
        var cp = gl.cps[c];
        if (cp[0] === 15) hasExplicitColor = true;
        if (cp0Native && c === 0) continue;
        if (cp[1] === "PATTACH_WORLDORIGIN") {
          var v = ("" + cp[2]).split(",").map(parseFloat);
          if (v.length !== 3 || isNaN(v[0]) || isNaN(v[1]) || isNaN(v[2])) v = [0, 0, 0];
          Particles.SetParticleControl(p, cp[0], v);
          continue;
        }
        var kind = ParticleAttachment_t[cp[1]];
        if (kind === undefined) kind = ParticleAttachment_t.PATTACH_ABSORIGIN_FOLLOW;
        var att = "" + cp[2], target = on;
        if (att.charAt(0) === "^") { att = att.substring(1); target = ent; }
        Particles.SetParticleControlEnt(p, cp[0], target, kind, att, [0, 0, 0], true);
      }
      if (gc && !hasExplicitColor) {
        Particles.SetParticleControl(p, 15, gc);
        Particles.SetParticleControl(p, 16, [1, 0, 0]);
      }
    } catch (err) {
      tryGet(function () { Particles.DestroyParticleEffect(p, true); });
      tryGet(function () { Particles.ReleaseParticleIndex(p); });
      return;
    }
    glowFx[key] = { p: p, ent: on, gem: gemKey };
    var where = (host ? "item model" : "hero") + "|" + fx;
    if (!glowHostLogged[where]) {
      glowHostLogged[where] = true;
      DSLSend("LOG glow " + fx + " on the " + (host ? "item model" : "hero"));
    }
  }
  function DSLGlowTick() {
    if (!activeOrRetire() || typeof Particles === "undefined") return;
    if (pendingGlows) {
      DSLClearGlows();
      glowList = pendingGlows;
      pendingGlows = null;
      glowHostLogged = {};
      DSLSend("LOG glows: " + glowList.length);
      return;
    }
    var alive = {};
    if (glowList.length) {
      var targets = collectGlowTargets();
      for (var t = 0; t < targets.length; t++) {
        var ent = targets[t][0], name = targets[t][1];
        for (var g = 0; g < glowList.length; g++) {
          var gl = glowList[g];
          if (gl.npc !== name || !isGlowActiveForNpc(gl)) continue;
          var host = hostOf(gl, ent);
          if (!host && gl.place === 3 && gl.item) continue;
          if (!host && gl.place !== 3 && gl.item && itemHosts[gl.item] && itemHosts[gl.item].length) continue;
          var on = host ? host[0] : ent;
          var fxs = host ? [gl.fx] : (gl.parts || [gl.fx]);
          var gc = entityGems[ent] || (host ? entityGems[host[0]] : null);
          var gemKey = gc ? (gc[0] + "," + gc[1] + "," + gc[2]) : "";
          var slotTag = gl.place === 3 ? ("|g" + g) : "";
          for (var f = 0; f < fxs.length; f++) {
            var key = (host ? "h" + host[1] + (host[4] ? "c" : "") : ent) + "|" + fxs[f] + slotTag;
            alive[key] = true;
            if (key in glowFx) {
              if (glowFx[key].gem === gemKey) continue;
              dropGlow(key);
            }
            spawnGlowEffect(gl, ent, host, on, fxs[f], gc, gemKey, key);
          }
        }
      }
    }
    for (var k in glowFx) {
      if (!alive[k]) dropGlow(k);
    }
  }

  // === 6. Loops, Scene Refresh & C++ Facade ===
  function DSLHeroName(ent, player) {
    var n = tryGet(function () { return Entities.GetUnitName(ent) || ""; }, "");
    if (!n && player >= 0 && Players.GetPlayerSelectedHero) {
      n = tryGet(function () { return Players.GetPlayerSelectedHero(player) || ""; }, "");
    }
    if (!n) {
      n = tryGet(function () { return Entities.GetClassname(ent) || ""; }, "");
    }
    return n.indexOf("npc_dota_hero_") === 0 ? n : "";
  }
  function syncMatchHero() {
    var heroWhy = "";
    try {
      var me2 = Players.GetLocalPlayer();
      var hero = Players.GetPlayerHeroEntityIndex(me2);
      heroWhy = "player " + me2 + ", hero " + hero;
      if (!(hero > 0) && Players.GetLocalPlayerPortraitUnit) {
        var pu = Players.GetLocalPlayerPortraitUnit();
        heroWhy += ", portrait " + pu;
        if (pu > 0 && Entities.IsRealHero(pu) && Entities.GetPlayerOwnerID(pu) === me2) hero = pu;
      }
      if (!(hero > 0)) {
        var hs = Entities.GetAllHeroEntities() || [];
        heroWhy += ", heroes " + hs.length;
        for (var hi = 0; hi < hs.length && !(hero > 0); hi++) {
          if (Entities.IsRealHero(hs[hi]) && Entities.GetPlayerOwnerID(hs[hi]) === me2) hero = hs[hi];
        }
      }
      var heroKey = hero > 0 ? hero + "|" + DSLHeroName(hero, me2) : "";
      if (heroKey && heroKey !== lastHero) { lastHero = heroKey; DSLSend("HERO " + heroKey); }
    } catch (err) { heroWhy += " error " + err; }
    if (!lastHero && heroWhy !== lastHeroWhy) {
      lastHeroWhy = heroWhy;
      DSLSend("LOG no hero yet (" + loopKind + "): " + heroWhy);
    }
  }
  function syncPersonaSwitches(inMenu, preGame) {
    if (inMenu) {
      try {
        var hpp = root.FindChildrenWithClassTraverse("DashboardPage");
        for (var pi2 = 0; pi2 < hpp.length; pi2++) {
          var hpg = hpp[pi2];
          if (hpg.paneltype !== "DOTAHeroPageNewV2" || !hpg.visible) continue;
          (function (page) {
            var nameOf = function () {
              var hn = page.FindChildTraverse("HeroName");
              var lab = hn ? hn.FindChildrenWithClassTraverse("TitleExtraLarge")[0] : null;
              return lab ? lab.text : "";
            };
            DSLPersonaSwitch(page.FindChildTraverse("PersonaSelector"), nameOf);
            DSLPersonaSwitch(page.FindChildTraverse("PersonaSelector2"), nameOf);
            DSLShowNativeGemBadges(page);
          })(hpg);
        }
      } catch (err) { DSLSend("LOG persona error " + err); }
    } else if (loopKind === "hud" && preGame) {
      try {
        var strat = root.FindChildTraverse("StrategyScreen");
        if (strat) {
          DSLPersonaSwitch(strat.FindChildTraverse("PersonaSelector"), function () {
            var sn = strat.FindChildTraverse("SelectedHeroName");
            return sn ? sn.text : "";
          });
        }
      } catch (err) { DSLSend("LOG strategy persona error " + err); }
    }
  }
  function tick() {
    var nextDelay = 0.5;
    try {
      if (!activeOrRetire()) return;
      root.SetAttributeString("dsl_hb", "" + Date.now());
      var inMenu = tryGet(function () { return typeof Game !== "undefined" && Game.GetState() === 0; }, false);
      var leavingMenu = lastMenu === true && !inMenu;
      if (inMenu !== lastMenu) { lastMenu = inMenu; DSLSend("MENU " + (inMenu ? 1 : 0)); }
      var preGame = false;
      var leavingPreGame = false;
      if (!inMenu) {
        preGame = tryGet(function () { return Game.GameStateIsBefore(DOTA_GameState.DOTA_GAMERULES_STATE_PRE_GAME); }, true);
        leavingPreGame = lastPreGame === true && !preGame;
        if (preGame !== lastPreGame) { lastPreGame = preGame; DSLSend("PREGAME " + (preGame ? 1 : 0)); }
      } else {
        lastPreGame = null;
        lastHero = "";
        lastHeroWhy = "";
      }
      if (leavingPreGame) {
        var strayPop = root.FindChildTraverse("DSLGemPopup");
        if (strayPop && strayPop.IsValid()) strayPop.DeleteAsync(0);
      }
      var inActiveMatch = !inMenu && !preGame;
      var dashHidden = inActiveMatch && loopKind === "dash" && (!root.visible || root.BHasClass("Hidden"));
      if (!inMenu) syncMatchHero();
      syncPersonaSwitches(inMenu, preGame);
      if (((inMenu && loopKind === "dash") || preGame) && Date.now() - dslDetailsTicked > 400) {
        try { DSLGemTick(root); } catch (err) { DSLSend("LOG gem error " + err); }
      }
      if (!inActiveMatch || loopKind === "hud") DSLSend("GTICK " + loopKind);
      if (loopKind === "dash" && inMenu) DSLGlowTick(); else DSLForgetGlows(leavingMenu);
      if (dashHidden) nextDelay = 2.0;
    } catch (e) {
      DSLSend("LOG error " + e);
    }
    $.Schedule(nextDelay, tick);
  }
  function fastTick() {
    var delay = lastMenu ? 0.15 : 0.08;
    try {
      if (!activeOrRetire()) return;
      var inActiveMatch = lastMenu === false && lastPreGame === false;
      if (inActiveMatch && loopKind === "dash" && (!root.visible || root.BHasClass("Hidden"))) {
        $.Schedule(0.5, fastTick);
        return;
      }
      if (lastMenu !== null) {
        DSLSend("TICK " + loopKind + "|" + (DSLTextInputActive(root) ? "1" : "0"));
      }
      if (lastMenu === false) {
        var pickedHero = tryGet(function () {
          return Players.GetPlayerSelectedHero ? Players.GetPlayerSelectedHero(Players.GetLocalPlayer()) : "";
        }, "");
        if (pickedHero && pickedHero !== lastPicked && pickedHero.indexOf("npc_dota_hero_") === 0) {
          lastPicked = pickedHero;
          DSLSend("PICKED " + pickedHero);
        }
      } else if (lastMenu) {
        lastPicked = "";
      }
    } catch (e) {}
    $.Schedule(delay, fastTick);
  }
  function detailsWatchTick() {
    var delay = 0.1;
    try {
      if (!activeOrRetire()) return;
      var watchDash = loopKind === "dash" && (lastMenu === true || lastPreGame === true);
      var watchHud = loopKind === "hud" && lastMenu === false && lastPreGame === true;
      if (!watchDash && !watchHud) {
        delay = 0.3;
      } else {
        refreshPopupManagers();
        if (watchDash && (!cachedDashPages || !cachedDashPages.IsValid())) {
          cachedDashPages = root.FindChildTraverse("DashboardPages");
        }
        var checkHost = function (host) {
          if (!host || !host.IsValid()) return;
          for (var i = 0; i < host.GetChildCount(); i++) {
            var ch = host.GetChild(i);
            if (!ch || !ch.IsValid() || !ch.visible) continue;
            if (ch.paneltype === "PopupItemDetails" || ch.paneltype === "DOTAOwnedItemDetailsPage") {
              if (DSLGemTick(root, ch)) dslDetailsTicked = Date.now();
            }
          }
        };
        checkHost(cachedPopupMgr);
        if (cachedDashPopupMgr && cachedDashPopupMgr !== cachedPopupMgr) checkHost(cachedDashPopupMgr);
        if (watchDash) checkHost(cachedDashPages);
      }
    } catch (e) {}
    $.Schedule(delay, detailsWatchTick);
  }
  function reloadScenesIn(container) {
    if (!container || !container.IsValid() || !container.visible) return 0;
    var stack = [container], n = 0, reloaded = 0;
    while (stack.length && n < 6000) {
      var p = stack.pop();
      n++;
      if (!p.visible) continue;
      if (p.paneltype === "DOTAUIEconSetPreview" || p.id === "ModelPreview") {
        var scene = p.FindChildTraverse("Preview3DItems") || p;
        if (scene && typeof scene.ReloadScene === "function") { scene.ReloadScene(); reloaded++; }
        continue;
      }
      if (p.paneltype === "DOTAScenePanel" && typeof p.ReloadScene === "function") {
        p.ReloadScene();
        reloaded++;
        continue;
      }
      for (var c = 0; c < p.GetChildCount(); c++) stack.push(p.GetChild(c));
    }
    return reloaded;
  }
  var DSLRefresh = ns.refresh = function (quick) {
    try {
      if (!quick) {
        var totalReloaded = 0;
        totalReloaded += reloadScenesIn(root.FindChildTraverse("ItemDetails"));
        refreshPopupManagers();
        [cachedPopupMgr, cachedDashPopupMgr].forEach(function (pm, idx) {
          if (!pm || !pm.IsValid() || (idx === 1 && pm === cachedPopupMgr)) return;
          for (var pi = 0; pi < pm.GetChildCount(); pi++) {
            var ch = pm.GetChild(pi);
            if (ch && ch.visible && (ch.paneltype === "PopupItemDetails" || ch.paneltype === "DOTAOwnedItemDetailsPage")) {
              totalReloaded += reloadScenesIn(ch);
            }
          }
        });
        var dashPages = root.FindChildrenWithClassTraverse("DashboardPage");
        for (var di = 0; di < dashPages.length; di++) {
          var dp = dashPages[di];
          if (dp && dp.visible && dp.paneltype === "DOTAOwnedItemDetailsPage") {
            totalReloaded += reloadScenesIn(dp);
          }
        }
        if (totalReloaded > 0) {
          DSLSend("LOG refresh: item page previews reloaded: " + totalReloaded);
          scheduleCurrent(0.08, function () { if (lastMenu) DSLGlowTick(); });
          scheduleCurrent(0.28, function () { if (lastMenu) DSLGlowTick(); });
        }
      }
    } catch (e) { DSLSend("LOG refresh: item page error " + e); }
    var pages = root.FindChildrenWithClassTraverse("DashboardPage");
    for (var i = 0; i < pages.length; i++) {
      var hp = pages[i];
      if (hp.paneltype !== "DOTAHeroPageNewV2" || !hp.visible) continue;
      if (quick) {
        $.DispatchEvent("DOTALoadoutChanged");
        return;
      }
      scheduleCurrent(0, function () {
        if (!hp.IsValid() || !hp.visible) return;
        $.DispatchEvent("DOTALoadoutChanged");
        var model = hp.FindChildTraverse("FocusedHeroSetPreview");
        var scene3d = model ? model.FindChildTraverse("Preview3DItems") : null;
        if (scene3d && scene3d.IsValid() && typeof scene3d.ReloadScene === "function") scene3d.ReloadScene();
      });
      return;
    }
    $.DispatchEvent("DOTALoadoutChanged");
  };

  // Thin global facade for calls injected from C++.
  rootGlobal.DSLSetGems = DSLSetGems;
  rootGlobal.DSLSetEthereals = DSLSetEthereals;
  rootGlobal.DSLSetKinetics = DSLSetKinetics;
  rootGlobal.DSLSetItemHosts = DSLSetItemHosts;
  rootGlobal.DSLSetEntityGems = DSLSetEntityGems;
  rootGlobal.DSLSetQuickHeroes = DSLSetQuickHeroes;
  rootGlobal.DSLClearGlows = DSLClearGlows;
  rootGlobal.DSLSetGlows = DSLSetGlows;
  rootGlobal.DSLRefresh = DSLRefresh;

  fastTick();
  detailsWatchTick();
  DSLSend("LOOP " + loopKind);
  DSLSend("LOG loop started in " + ctx.id + " (" + loopKind + ", root " + root.id + ")");
  tick();
})((typeof globalThis !== "undefined") ? globalThis : (function () { return this; })());
