//! Injects ambient `particle_create` effects into a compiled `.vmdl_c` via
//! `DATA.m_modelInfo.m_keyValueText` (`particle_cfg_list`) and `RERL`.
//!
//! Uses Valve's native `vmdlkeys4` KV3 text format observed on Dota 2 models so
//! Source 2 creates and attaches the ambient particle systems automatically
//! without requiring `items_game.txt` or runtime DLL hooks.

use std::collections::HashSet;

use super::kv3_codec::{Kv3Doc, Kv3Node, Kv3Val};
use super::resource::{normalize_rerl_path, S2Resource};

const VMDLKEYS4_HEADER: &str = "<!-- kv3 encoding:text:version{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d} format:vmdlkeys4:version{9f5c1002-f19f-470c-bd42-c3c26c063d33} -->";

/// Injects `particles` (e.g. `particles/econ/items/.../ambient.vpcf`) into
/// `DATA.m_modelInfo.m_keyValueText` (`particle_cfg_list`) and registers each
/// particle path in `RERL`.
pub fn inject_ambient_particles(res: &mut S2Resource, particles: &[String]) -> bool {
    let cleaned: Vec<String> = collect_unique_vpcf(particles);
    if cleaned.is_empty() {
        return false;
    }
    let Some(data_raw) = res.block(b"DATA") else {
        return false;
    };
    let Some(mut data_doc) = Kv3Doc::parse(data_raw) else {
        return false;
    };

    let current_text = data_doc
        .root
        .get("m_modelInfo")
        .and_then(|mi| mi.get("m_keyValueText"))
        .and_then(Kv3Node::as_str)
        .unwrap_or("")
        .to_string();

    let (merged_text, added_paths) = merge_particle_cfg_text(&current_text, &cleaned);
    if added_paths.is_empty() {
        // Still ensure RERL has every listed particle just in case.
        return res.ensure_rerl_paths(&cleaned);
    }

    if let Some(mi) = data_doc.root.get_mut("m_modelInfo") {
        mi.set_field("m_keyValueText", Kv3Node::str(merged_text));
    } else {
        data_doc.root.set_field(
            "m_modelInfo",
            Kv3Node::obj(vec![("m_keyValueText".into(), Kv3Node::str(merged_text))]),
        );
    }

    res.set_block(b"DATA", data_doc.serialize_v4());
    res.ensure_rerl_paths(&cleaned);
    true
}

/// Extracts all `.vpcf` resource paths listed in `particle_cfg_list` of `m_keyValueText`.
pub fn extract_particle_cfg_paths(kv_text: &str) -> Vec<String> {
    let Some(kv) = crate::kv3::Kv3::parse(kv_text) else {
        return Vec::new();
    };
    let Some(list) = kv.get("particle_cfg_list").and_then(|v| v.as_arr()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in list {
        if let Some(name) = entry.get("name").and_then(|v| v.as_str()) {
            let norm = normalize_rerl_path(name);
            if norm.ends_with(".vpcf") && !out.contains(&norm) {
                out.push(norm);
            }
        }
    }
    out
}

fn collect_unique_vpcf(paths: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for raw in paths {
        let norm = normalize_rerl_path(raw);
        if norm.ends_with(".vpcf") && seen.insert(norm.clone()) {
            out.push(norm);
        }
    }
    out
}

fn format_particle_entry(path: &str) -> String {
    format!("\t\t{{\n\t\t\tname = resource:\"{path}\"\n\t\t\tconfig = \"preview\"\n\t\t}},\n")
}

/// Merges `new_particles` into an existing `m_keyValueText` KV3 string (or creates a
/// new `vmdlkeys4` block when empty), preserving any unrelated model key-values.
pub(crate) fn merge_particle_cfg_text(
    existing_text: &str,
    new_particles: &[String],
) -> (String, Vec<String>) {
    let existing_paths: HashSet<String> = extract_particle_cfg_paths(existing_text)
        .into_iter()
        .collect();
    let to_add: Vec<String> = new_particles
        .iter()
        .map(|p| normalize_rerl_path(p))
        .filter(|p| p.ends_with(".vpcf") && !existing_paths.contains(p))
        .collect();
    if to_add.is_empty() {
        return (existing_text.to_string(), Vec::new());
    }

    let trimmed = existing_text.trim();
    if trimmed.is_empty() {
        let mut body = String::from(VMDLKEYS4_HEADER);
        body.push_str("\n{\n\tparticle_cfg_list = \n\t[\n");
        for p in &to_add {
            body.push_str(&format_particle_entry(p));
        }
        body.push_str("\t]\n}\n");
        return (body, to_add);
    }

    // Case 1: existing `particle_cfg_list = [ ... ]` block -> append entries before its closing `]`.
    if let Some(pos) = find_kv3_key(existing_text, "particle_cfg_list") {
        if let Some(open_rel) = existing_text[pos..].find('[') {
            let open = pos + open_rel;
            if let Some(close) = matching_bracket(existing_text, open, '[', ']') {
                let mut out = String::with_capacity(existing_text.len() + to_add.len() * 96);
                let prefix = &existing_text[..close];
                let inner_trimmed = existing_text[open + 1..close].trim_end();
                let needs_comma = !inner_trimmed.is_empty() && !inner_trimmed.ends_with(',');
                if needs_comma {
                    let cut = open + 1 + inner_trimmed.len();
                    out.push_str(&existing_text[..cut]);
                    out.push(',');
                    out.push_str(&existing_text[cut..close]);
                } else {
                    out.push_str(prefix);
                }
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                for p in &to_add {
                    out.push_str(&format_particle_entry(p));
                }
                out.push_str(&existing_text[close..]);
                return (out, to_add);
            }
        }
    }

    // Case 2: existing KV3 root `{ ... }` without `particle_cfg_list` -> insert before final `}`.
    if let Some(close_brace) = existing_text.rfind('}') {
        let mut out = String::with_capacity(existing_text.len() + to_add.len() * 96 + 64);
        out.push_str(&existing_text[..close_brace]);
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("\tparticle_cfg_list = \n\t[\n");
        for p in &to_add {
            out.push_str(&format_particle_entry(p));
        }
        out.push_str("\t]\n");
        out.push_str(&existing_text[close_brace..]);
        return (out, to_add);
    }

    // Fallback: replace malformed non-KV3 text with a valid vmdlkeys4 document.
    let mut body = String::from(VMDLKEYS4_HEADER);
    body.push_str("\n{\n\tparticle_cfg_list = \n\t[\n");
    for p in &to_add {
        body.push_str(&format_particle_entry(p));
    }
    body.push_str("\t]\n}\n");
    (body, to_add)
}

fn find_kv3_key(s: &str, key: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let kbytes = key.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        // Skip single-line comments `// ...` and block comments `/* ... */` / `<!-- ... -->`.
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        if b == b'<' && bytes.get(i..i + 4) == Some(b"<!--") {
            if let Some(rel) = s[i + 4..].find("-->") {
                i += 4 + rel + 3;
                continue;
            }
        }
        if b == b'"' {
            in_str = true;
            i += 1;
            continue;
        }
        if bytes.get(i..i + kbytes.len()) == Some(kbytes) {
            let prev_ok = i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            let next_b = bytes.get(i + kbytes.len()).copied();
            let next_ok = next_b.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == b'_'));
            if prev_ok && next_ok {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn matching_bracket(s: &str, open: usize, open_ch: char, close_ch: char) -> Option<usize> {
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    for (rel, ch) in s[open..].char_indices() {
        if in_str {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_str = false;
            }
            continue;
        }
        if ch == '"' {
            in_str = true;
        } else if ch == open_ch {
            depth += 1;
        } else if ch == close_ch {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(open + rel);
            }
        }
    }
    None
}

/// Ensures `m_modelInfo` exists as a KV3 object if needed by callers inspecting `DATA`.
#[allow(dead_code)]
pub(crate) fn has_particle_cfg(data_root: &Kv3Node) -> bool {
    matches!(
        data_root
            .get("m_modelInfo")
            .and_then(|m| m.get("m_keyValueText"))
            .map(|v| &v.val),
        Some(Kv3Val::Str(s)) if !extract_particle_cfg_paths(s).is_empty()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::s2patch::kv3_codec::GENERIC_FORMAT_GUID;

    #[test]
    fn injects_and_deduplicates_particle_cfg_list_and_rerl() {
        let data_doc = Kv3Doc {
            format_guid: GENERIC_FORMAT_GUID,
            root: Kv3Node::obj(vec![(
                "m_modelInfo".into(),
                Kv3Node::obj(vec![("m_keyValueText".into(), Kv3Node::str(""))]),
            )]),
        };
        let mut res = S2Resource {
            header_version: 12,
            resource_version: 1,
            blocks: vec![(*b"DATA", data_doc.serialize_v4())],
            trailing: Vec::new(),
        };

        assert!(inject_ambient_particles(
            &mut res,
            &[
                "particles/econ/items/axe/axe_weapon_ambient.vpcf_c".into(),
                "particles/econ/items/axe/axe_weapon_ambient.vpcf".into(),
            ]
        ));

        let data_after = Kv3Doc::parse(res.block(b"DATA").unwrap()).unwrap();
        let text = data_after
            .root
            .get("m_modelInfo")
            .unwrap()
            .get("m_keyValueText")
            .unwrap()
            .as_str()
            .unwrap();
        assert!(text.contains("format:vmdlkeys4"));
        assert_eq!(
            extract_particle_cfg_paths(text),
            vec!["particles/econ/items/axe/axe_weapon_ambient.vpcf"]
        );
        assert!(res
            .parse_rerl()
            .iter()
            .any(|(_, p)| p == "particles/econ/items/axe/axe_weapon_ambient.vpcf"));

        // Second injection appends a new particle while preserving existing one.
        assert!(inject_ambient_particles(
            &mut res,
            &["particles/econ/items/axe/axe_second.vpcf".into()]
        ));
        let data_after2 = Kv3Doc::parse(res.block(b"DATA").unwrap()).unwrap();
        let text2 = data_after2
            .root
            .get("m_modelInfo")
            .unwrap()
            .get("m_keyValueText")
            .unwrap()
            .as_str()
            .unwrap();
        assert_eq!(
            extract_particle_cfg_paths(text2),
            vec![
                "particles/econ/items/axe/axe_weapon_ambient.vpcf",
                "particles/econ/items/axe/axe_second.vpcf"
            ]
        );
    }

    #[test]
    fn inserts_missing_comma_when_appending_to_existing_particle_cfg_list() {
        let existing = format!(
            "{VMDLKEYS4_HEADER}\n{{\n\tparticle_cfg_list =\n\t[\n\t\t{{\n\t\t\tname = resource:\"particles/a.vpcf\"\n\t\t\tconfig = \"preview\"\n\t\t}}\n\t]\n}}\n"
        );
        let (merged, added) = merge_particle_cfg_text(&existing, &["particles/b.vpcf".into()]);
        assert_eq!(added, vec!["particles/b.vpcf"]);
        assert!(
            merged.contains("\t\t},\n"),
            "expected comma before new entry:\n{merged}"
        );
        assert_eq!(
            extract_particle_cfg_paths(&merged),
            vec!["particles/a.vpcf", "particles/b.vpcf"]
        );
    }
}
