use super::*;

#[test]
fn catalog_reload_migrates_all_presets_only_after_successful_save() {
    let mut p = Profile {
        skins: vec!["10".into(), "11".into()],
        ..Default::default()
    };
    p.styles.insert("11".into(), 2);
    p.gems.insert("Blade B".into(), "Blue".into());
    let store = SharedStore::new(
        vec![p.clone(), p],
        1,
        Arc::default(),
        "old".into(),
        Config::default(),
    );
    let catalog = Arc::new(sample_catalog());
    assert!(store
        .replace_catalog(Arc::clone(&catalog), "new".into(), |_| Err("locked".into()))
        .is_err());
    assert!(store.snapshot_if_changed(0).is_none());
    let (old, assets) = store.catalog_and_assets();
    assert!(old.skins.is_empty());
    assert_eq!(assets, PathBuf::from("old"));
    let snap = store
        .replace_catalog(Arc::clone(&catalog), "new".into(), |profiles| {
            for profile in profiles {
                assert_eq!(profile.skins, ["11"]);
                assert_eq!(profile.styles["Blade B"], 2);
                assert_eq!(profile.gems["11"], "Blue");
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(snap.active, 1);
    assert_eq!(snap.rev, 1);
    assert_eq!(snap.profiles[1].styles["Blade B"], 2);
    let unchanged = store
        .replace_catalog(catalog, "new".into(), |_| panic!("already migrated"))
        .unwrap();
    assert_eq!(unchanged.rev, 1);
}

#[test]
fn kinetic_on_removed_item_does_not_consume_first_click() {
    let catalog = sample_catalog();
    let mut profile = Profile::default();
    for item in ["10", "11"] {
        equip_skin(&mut profile, &catalog, item);
        toggle_kinetic_gem(&mut profile, &catalog, item, "HeroA", 42);
    }
    assert_eq!(profile.skins, vec!["11"]);
    assert_eq!(profile.kinetic_gems["10"], vec![42]);
    assert_eq!(profile.kinetic_gems["11"], vec![42]);
    toggle_kinetic_gem(&mut profile, &catalog, "11", "HeroA", 42);
    assert!(profile.kinetic_gems.contains_key("10"));
    assert!(!profile.kinetic_gems.contains_key("11"));
}

fn sample_catalog() -> Catalog {
    let json = serde_json::json!({
        "skins": [
            { "id": "10", "name": "Blade A", "hero": "HeroA", "heroes": ["HeroA"], "slot": "weapon", "model": "models/a.vmdl" },
            { "id": "11", "name": "Blade B", "hero": "HeroA", "heroes": ["HeroA"], "slot": "weapon", "model": "models/b.vmdl" },
            { "id": "12", "name": "Persona A", "hero": "HeroA", "heroes": ["HeroA"], "slot": "persona_selector" },
            { "id": "13", "name": "Persona Blade", "hero": "HeroA", "heroes": ["HeroA"], "slot": "weapon_persona_1", "model": "models/pb.vmdl" },
            { "id": "14", "name": "Blade A - Offhand", "hero": "HeroA", "heroes": ["HeroA"], "slot": "offhand_weapon", "model": "models/o.vmdl" },
            { "id": "15", "name": "Shared Crown", "hero": "HeroA +1", "heroes": ["HeroA", "HeroB"], "slot": "head", "model": "models/c.vmdl" },
            { "id": "16", "name": "HeroB Helm", "hero": "HeroB", "heroes": ["HeroB"], "slot": "head", "model": "models/h.vmdl" },
            { "id": "17", "name": "General One", "hero": "—", "heroes": [], "slot": "courier", "model": "models/g1.vmdl" },
            { "id": "18", "name": "General Two", "hero": "—", "heroes": [], "slot": "courier", "model": "models/g2.vmdl" },
            { "id": "19", "name": "Spaced Blade", "hero": "Hero A", "heroes": ["Hero A"], "slot": "weapon", "model": "models/s.vmdl" }
        ]
    });
    let mut cat: Catalog = serde_json::from_value(json).unwrap();
    cat.rebuild_index();
    cat
}

#[test]
fn toggle_persona_item_equips_persona_selector_and_clears_native_slot() {
    let cat = sample_catalog();
    let mut p = Profile::default();
    p.skins.push("13".into());
    assert!(toggle_persona_item(
        &mut p,
        &cat,
        "HeroA",
        "weapon_persona_1",
        "10"
    ));
    assert!(!p.skins.contains(&"13".into()));
    assert!(p.skins.contains(&"12".into()));
    assert_eq!(
        p.persona_items
            .get("HeroA|weapon_persona_1")
            .map(String::as_str),
        Some("10")
    );
    assert!(!toggle_persona_item(
        &mut p,
        &cat,
        "HeroA",
        "weapon_persona_1",
        "10"
    ));
    assert!(!p.persona_items.contains_key("HeroA|weapon_persona_1"));
}

#[test]
fn prismatic_gem_keeps_one_color_per_hero_and_cleans_legacy_keys() {
    let cat = sample_catalog();
    let mut p = Profile::default();
    p.gems.insert("Blade B".into(), "OldColor".into());
    assert!(set_prismatic_gem(&mut p, &cat, "10", Some("  NewColor  ")));
    assert_eq!(p.gems.len(), 1);
    assert_eq!(p.gems.get("10").map(String::as_str), Some("NewColor"));
    assert!(set_prismatic_gem(&mut p, &cat, "10", None));
    assert!(p.gems.is_empty());
}

#[test]
fn ethereal_and_kinetic_ops_handle_legacy_keys_and_selection() {
    let cat = sample_catalog();
    let mut p = Profile::default();
    p.ethereal_gems.insert(
        "Blade A".into(),
        EtherealPick {
            effect: 1,
            color: Some("Red".into()),
            target: EtherealTarget::Item,
        },
    );
    assert!(set_ethereal_color(
        &mut p,
        &cat,
        "10",
        Some(" Blue ".into())
    ));
    assert_eq!(
        p.ethereal_gems
            .get("Blade A")
            .and_then(|e| e.color.as_deref()),
        Some("Blue")
    );

    set_ethereal_gem(&mut p, &cat, "10", Some(2), true);
    assert!(!p.ethereal_gems.contains_key("Blade A"));
    assert_eq!(
        p.ethereal_gems.get("10").and_then(|e| e.color.as_deref()),
        Some("Blue")
    );
    assert!(p.skins.contains(&"10".into()));
    set_ethereal_gem(&mut p, &cat, "10", Some(3), false);
    assert_eq!(
        p.ethereal_gems.get("10").and_then(|e| e.color.as_deref()),
        None
    );

    toggle_kinetic_gem(&mut p, &cat, "10", "HeroA", 42);
    assert_eq!(p.kinetic_gems.get("10"), Some(&vec![42]));
    apply_kinetic_op(&mut p, &cat, Some("11"), Some("HeroA"), "42:99");
    assert!(!p.kinetic_gems.contains_key("10"));
    assert_eq!(p.kinetic_gems.get("11"), Some(&vec![99]));
    assert!(clear_kinetic_gems(&mut p, &cat, None, "HeroA"));
    assert!(p.kinetic_gems.is_empty());
}

#[test]
fn set_persona_toggles_and_errors_on_unknown_hero() {
    let cat = sample_catalog();
    let mut p = Profile::default();
    assert_eq!(
        set_persona(&mut p, &cat, "hero a", Some(true)),
        Ok((true, true))
    );
    assert_eq!(
        set_persona(&mut p, &cat, "HeroA", Some(true)),
        Ok((true, false))
    );
    assert_eq!(set_persona(&mut p, &cat, "HeroA", None), Ok((false, true)));
    assert!(set_persona(&mut p, &cat, "Missing", None).is_err());
}

#[test]
fn shared_store_serializes_concurrent_updates_and_rolls_back_on_error() {
    let cat = Arc::new(sample_catalog());
    let store = Arc::new(SharedStore::new(
        vec![Profile::default()],
        0,
        Arc::clone(&cat),
        PathBuf::new(),
        Config::default(),
    ));
    let err = store.mutate_active_with(
        |p, _, _| {
            p.skins.push("10".into());
            Ok(Some(()))
        },
        |_| Err("disk full".into()),
    );
    assert!(err.is_err());
    assert!(store.snapshot_if_changed(0).is_none());

    let mut threads = Vec::new();
    for i in 0..8usize {
        let s = Arc::clone(&store);
        threads.push(std::thread::spawn(move || {
            let _ = s.mutate_active_with(
                |p, _, _| {
                    p.skins.push(format!("k{i}"));
                    Ok(Some(()))
                },
                |_| Ok(()),
            );
        }));
    }
    for t in threads {
        t.join().unwrap();
    }
    let snap = store.snapshot_if_changed(0).unwrap();
    assert_eq!(snap.rev, 8);
    assert_eq!(snap.profiles[0].skins.len(), 8);
}

#[test]
fn shared_store_updates_roll_back_profiles_and_active_index_together() {
    let cat = Arc::new(sample_catalog());
    let p0 = Profile {
        id: 1,
        name: "A".into(),
        ..Default::default()
    };
    let p1 = Profile {
        id: 2,
        name: "B".into(),
        ..Default::default()
    };
    let store = SharedStore::new(vec![p0, p1], 0, cat, PathBuf::new(), Config::default());

    // mutate_active_with rolls back in-place edits on Ok(None) and Err.
    let _ = store.mutate_active_with::<(), _, _>(
        |p, _, _| {
            p.skins.push("10".into());
            Ok(None)
        },
        |_| Ok(()),
    );
    let _ = store.mutate_active_with::<(), _, _>(
        |p, _, _| {
            p.skins.push("10".into());
            Err("abort".into())
        },
        |_| Ok(()),
    );
    assert!(store.snapshot_if_changed(0).is_none());

    // Selecting another preset updates the active index without changing profiles.json.
    let ((), selected) = store
        .update_profiles_with(
            |_, active, _| {
                *active = 1;
                ((), false)
            },
            |_| panic!("selection should not write profiles.json"),
        )
        .unwrap();
    assert!(selected.profiles[0].skins.is_empty());
    assert_eq!(selected.rev, 0);
    assert_eq!(selected.active, 1);
    assert_eq!(store.config().active_profile, 1);

    let remove_first = |ps: &mut Vec<Profile>, active: &mut usize, _: &Catalog| {
        ps.remove(0);
        *active = 0;
        ((), true)
    };
    let upd_err = store.update_profiles_with(remove_first, |_| Err("busy".into()));
    assert!(upd_err.is_err());
    assert_eq!(store.config().active_profile, 1);
    assert!(store.snapshot_if_changed(selected.rev).is_none());
    assert!(store.snapshot_if_changed(u64::MAX).unwrap().profiles == selected.profiles);

    let ((), snap) = store
        .update_profiles_with(remove_first, |_| Ok(()))
        .unwrap();
    assert_eq!(snap.rev, 1);
    assert_eq!(snap.active, 0);
    assert_eq!(snap.profiles.len(), 1);
    assert_eq!(snap.profiles[0].name, "B");
    assert_eq!(store.config().active_profile, 0);
}

#[test]
fn equip_toggle_styles_and_gem_edge_cases() {
    let cat = sample_catalog();
    let mut p = Profile::default();
    p.persona_items
        .insert("HeroA|weapon_persona_1".into(), "10".into());

    // Equipping native persona weapon clears overlapping cross-equipped persona_item.
    assert!(equip_skin(&mut p, &cat, "13").is_empty());
    assert!(!p.persona_items.contains_key("HeroA|weapon_persona_1"));
    assert!(
        matches!(toggle_skin(&mut p, &cat, "10"), ToggleOutcome::Added { replaced } if replaced.is_empty())
    );
    assert!(
        matches!(toggle_skin(&mut p, &cat, "11"), ToggleOutcome::Added { replaced } if replaced == vec!["Blade A"])
    );
    assert!(matches!(
        toggle_skin(&mut p, &cat, "11"),
        ToggleOutcome::Removed
    ));

    // set_styles propagates to matching set pieces worn via persona_items too.
    p.persona_items
        .insert("HeroA|offhand_weapon_persona_1".into(), "14".into());
    assert!(set_styles(&mut p, &cat, ["Blade A"], 1, false));
    assert_eq!(p.styles.get("Blade A"), Some(&1));
    assert_eq!(p.styles.get("Blade A - Offhand"), Some(&1));
    assert!(set_styles(&mut p, &cat, ["Blade A"], 0, false));
    assert!(p.styles.is_empty());

    // Prismatic gem on general items does not clear other general items; multi-hero clears both heroes.
    assert!(set_prismatic_gem(&mut p, &cat, "17", Some("Gold")));
    assert!(set_prismatic_gem(&mut p, &cat, "18", Some("Silver")));
    assert_eq!(p.gems.get("17").map(String::as_str), Some("Gold"));
    assert_eq!(p.gems.get("18").map(String::as_str), Some("Silver"));
    assert!(set_prismatic_gem(&mut p, &cat, "16", Some("OldB")));
    assert!(set_prismatic_gem(&mut p, &cat, "15", Some("Multi")));
    assert!(!p.gems.contains_key("16"));
    assert_eq!(p.gems.get("15").map(String::as_str), Some("Multi"));

    // Unknown id in set_ethereal_gem must not be inserted into profile.skins.
    set_ethereal_gem(&mut p, &cat, "9999", Some(5), false);
    assert!(!p.skins.contains(&"9999".into()));

    // apply_kinetic_op "-" without hero clears item_id; schema::norm matches hyphenated/spaced hero keys.
    p.kinetic_gems.insert("17".into(), vec![7]);
    apply_kinetic_op(&mut p, &cat, Some("17"), None, "-");
    assert!(!p.kinetic_gems.contains_key("17"));
    p.kinetic_gems.insert("hero:Hero-A".into(), vec![33]);
    assert!(remove_kinetic_gem(&mut p, &cat, None, "Hero A", 33));
    assert!(p.kinetic_gems.is_empty());

    // is_ethereal_colorable handles None and EtherealGem entries.
    assert!(!is_ethereal_colorable(None, 1));
    let gems = vec![crate::gems::EtherealGem {
        id: 15,
        label_en: "E".into(),
        label_ru: "E".into(),
        system: "p".into(),
        attach_type: String::new(),
        default_color: None,
        seasonal: false,
        colorable: true,
    }];
    assert!(is_ethereal_colorable_in(&gems, 15));
    assert!(!is_ethereal_colorable_in(&gems, 99));

    // Persona items active in persona_items must not be duplicated into classic skins
    // when socketing ethereal/kinetic gems, and *_persona_1 slots count as wearable.
    assert!(crate::schema::wearable_slot_any("weapon_persona_1"));
    assert!(!crate::schema::wearable_slot_any("taunt_persona_1"));
    let mut p2 = Profile::default();
    p2.skins.extend(["11".to_string(), "12".to_string()]);
    p2.persona_items
        .insert("HeroA|offhand_weapon_persona_1".into(), "14".into());
    p2.persona_items
        .insert("HeroA|weapon_persona_1".into(), "13".into());
    set_ethereal_gem(&mut p2, &cat, "14", Some(5), false);
    toggle_kinetic_gem(&mut p2, &cat, "14", "HeroA", 99);
    set_ethereal_gem(&mut p2, &cat, "13", Some(6), false);
    assert_eq!(p2.skins, vec!["11".to_string(), "12".to_string()]);
    assert_eq!(
        p2.ethereal_gems.get("13").map(|e| &e.target),
        Some(&crate::config::EtherealTarget::Item)
    );
    // Once persona is off, socketing a classic-slot item still equips it into classic skins,
    // while a *_persona_1 item stays out of classic skins.
    p2.skins.retain(|id| id != "12");
    set_ethereal_gem(&mut p2, &cat, "13", Some(7), false);
    assert_eq!(p2.skins, vec!["11".to_string()]);
    set_ethereal_gem(&mut p2, &cat, "14", Some(8), false);
    assert_eq!(p2.skins, vec!["11".to_string(), "14".to_string()]);
}
