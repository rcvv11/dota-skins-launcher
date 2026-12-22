/// Catalog-wide `(empty_slots, skip_model_combine)` entries for `dota_skins_schema`.
pub(crate) type SchemaLayout = (
    std::collections::HashSet<(String, String)>,
    Vec<(String, String)>,
);

/// Computes catalog-wide empty-slot stand-ins and `skip_model_combine` slots for `dota_skins_schema`.
pub(crate) fn schema_layout(
    data: &crate::gamedata::GameData,
    catalog: &crate::catalog::Catalog,
) -> SchemaLayout {
    let mut slots = std::collections::HashSet::new();
    let mut no_merge = Vec::new();
    for s in catalog.skins.iter().filter(|s| !s.is_general()) {
        let npcs: Vec<String> = s
            .hero_names()
            .iter()
            .filter_map(|h| data.npcs.get(&crate::schema::norm(h)).cloned())
            .collect();
        if s.model.is_some() && crate::schema::wearable_slot(&s.slot) {
            for npc in &npcs {
                slots.insert((npc.to_ascii_lowercase(), s.slot.to_ascii_lowercase()));
            }
        }
        if data
            .index
            .skips_model_combine(&crate::visuals::ItemRef::of(s))
        {
            for npc in npcs {
                no_merge.push((npc, s.slot.clone()));
            }
        }
    }
    // Keep persona heroes' wearables unmerged so live body swaps keep pieces attached.
    for s in catalog
        .skins
        .iter()
        .filter(|s| s.slot == "persona_selector")
    {
        for hero in s.hero_names() {
            let Some(npc) = data.npcs.get(&crate::schema::norm(hero)) else {
                continue;
            };
            let lower = npc.to_ascii_lowercase();
            let mut hero_slots: Vec<String> = slots
                .iter()
                .filter(|(n, _)| *n == lower)
                .map(|(_, slot)| slot.clone())
                .collect();
            if let Some(hm) = catalog.hero_models.get(hero) {
                hero_slots.extend(hm.defaults.keys().map(|k| k.to_ascii_lowercase()));
            }
            for slot in hero_slots {
                no_merge.push((npc.clone(), slot));
            }
        }
    }
    for ((npc, slot), rules) in &data.persona_slot_rules {
        let base = slot.strip_suffix("_persona_1").unwrap_or(slot);
        if crate::schema::wearable_slot(base)
            && rules
                .iter()
                .any(|r| !r.has_inclusions || !r.inclusions.is_empty())
        {
            slots.insert((npc.to_ascii_lowercase(), slot.to_ascii_lowercase()));
        }
    }
    no_merge.sort();
    no_merge.dedup();
    (slots, no_merge)
}
