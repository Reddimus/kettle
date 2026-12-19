use std::path::Path;

const FAMILY: &[(&str, &str)] = &[
    ("merman", "0.9.4"),
    ("merman-core", "0.9.4"),
    ("merman-render", "0.9.4"),
    ("dugong", "0.9.4"),
    ("dugong-graphlib", "0.9.4"),
    ("manatee", "0.9.4"),
    // Not merman's own, but merman-render's Markdown parser, which the
    // gallery extraction shares rather than locking a second copy.
    ("pulldown-cmark", "0.13.6"),
    // Not merman's own, but merman-core's YAML parser, shared for front matter.
    ("granit-parser", "2.2.0"),
    ("roughr-merman", "0.12.8"),
    // The PDF renderer, its interpreter and its parser: one version of each.
    ("hayro", "0.9.0"),
    ("hayro-interpret", "0.9.0"),
    ("resvg", "0.50.0"),
    ("usvg", "0.50.0"),
    ("hayro-syntax", "0.9.0"),
];

fn contract(manifest: &toml::Value, lock: &toml::Value) -> Result<(), String> {
    let dependencies = manifest["target"]["cfg(any(target_os = \"macos\", target_os = \"linux\"))"]
        ["dependencies"]
        .as_table()
        .ok_or("missing native media dependencies")?;
    let packages = lock["package"]
        .as_array()
        .ok_or("missing locked packages")?;
    for &(name, version) in FAMILY {
        let dependency = dependencies
            .get(name)
            .ok_or_else(|| format!("missing {name} pin"))?;
        if dependency.get("version").and_then(toml::Value::as_str)
            != Some(format!("={version}").as_str())
            || dependency
                .get("default-features")
                .and_then(toml::Value::as_bool)
                != Some(false)
        {
            return Err(format!("{name} must pin ={version} with defaults disabled"));
        }
        let matches: Vec<_> = packages
            .iter()
            .filter(|package| package.get("name").and_then(toml::Value::as_str) == Some(name))
            .collect();
        if matches.len() != 1
            || matches[0].get("version").and_then(toml::Value::as_str) != Some(version)
        {
            return Err(format!("{name} must resolve once at {version}"));
        }
    }
    let mut features: Vec<_> = dependencies["merman"]["features"]
        .as_array()
        .ok_or("missing Merman features")?
        .iter()
        .map(|feature| feature.as_str().ok_or("non-string Merman feature"))
        .collect::<Result<_, _>>()?;
    features.sort_unstable();
    if features != ["all-diagrams", "layout-cytoscape", "svg"] {
        return Err("Merman must enable only all-diagrams, layout-cytoscape and svg".into());
    }
    // hayro embeds the fonts and CMaps the PDF standard requires, so nothing
    // is read from the system; its SIMD image scaler stays off.
    let mut features: Vec<_> = dependencies["hayro"]["features"]
        .as_array()
        .ok_or("missing hayro features")?
        .iter()
        .map(|feature| feature.as_str().ok_or("non-string hayro feature"))
        .collect::<Result<_, _>>()?;
    features.sort_unstable();
    if features != ["embed-cmaps", "embed-fonts"] {
        return Err("hayro must enable only embed-cmaps and embed-fonts".into());
    }
    // resvg and usvg keep system-fonts, memmap-fonts, and embedded raster
    // decoding off; only text shaping with job-provided fonts is enabled.
    for name in ["resvg", "usvg"] {
        let mut features: Vec<_> = dependencies[name]
            .get("features")
            .and_then(toml::Value::as_array)
            .ok_or_else(|| format!("missing {name} features"))?
            .iter()
            .map(|feature| feature.as_str().ok_or("non-string SVG feature"))
            .collect::<Result<_, _>>()?;
        features.sort_unstable();
        if features != ["text"] {
            return Err(format!("{name} must enable only text"));
        }
    }
    Ok(())
}

fn manifest_and_lock() -> (toml::Value, toml::Value) {
    let crate_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let manifest: toml::Value =
        toml::from_str(&std::fs::read_to_string(crate_root.join("Cargo.toml")).unwrap()).unwrap();
    let lock: toml::Value =
        toml::from_str(&std::fs::read_to_string(crate_root.join("../../Cargo.lock")).unwrap())
            .unwrap();
    (manifest, lock)
}

#[test]
fn actual_media_family_manifest_and_lock_stay_at_the_reviewed_versions() {
    let (manifest, lock) = manifest_and_lock();
    contract(&manifest, &lock).unwrap();
}

fn dependabot_patterns<'a>(config: &'a str, group: &str, key: &str) -> Vec<&'a str> {
    let (_, group) = config
        .split_once(&format!("\n      {group}:\n"))
        .unwrap_or_else(|| panic!("missing Dependabot group {group}"));
    group
        .lines()
        .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
        .take_while(|line| line.starts_with("        "))
        .skip_while(|line| line.trim() != format!("{key}:"))
        .skip(1)
        .map_while(|line| line.strip_prefix("          - "))
        .map(|pattern| pattern.trim_matches(['\'', '"']))
        .collect()
}

#[test]
fn usvg_companions_match_usvg() {
    let (mut manifest, lock) = manifest_and_lock();
    let dependencies = dependencies(&mut manifest);
    let packages = lock["package"].as_array().unwrap();
    let usvg = packages
        .iter()
        .find(|package| package["name"].as_str() == Some("usvg"))
        .expect("usvg is missing from Cargo.lock");
    let usvg_dependencies = usvg["dependencies"].as_array().unwrap();
    let config = include_str!("../../../.github/dependabot.yml");
    let patterns = dependabot_patterns(config, "svg-renderer-family", "patterns");
    let excludes = dependabot_patterns(config, "cargo-patch-and-minor", "exclude-patterns");

    for name in [
        "roxmltree",
        "xmlwriter",
        "skrifa",
        "unicode-script",
        "simplecss",
    ] {
        let mut entry = usvg_dependencies
            .iter()
            .map(|dep| dep.as_str().unwrap().split_whitespace())
            .find(|fields| fields.clone().next() == Some(name))
            .unwrap_or_else(|| panic!("usvg does not depend on {name}"));
        let locked_version = entry.nth(1);
        let mut versions = packages
            .iter()
            .filter(|package| package["name"].as_str() == Some(name))
            .map(|package| package["version"].as_str().unwrap())
            .filter(|version| locked_version.is_none_or(|locked| locked == *version));
        let version = versions
            .next()
            .unwrap_or_else(|| panic!("missing lock entry for usvg's {name}"));
        assert!(versions.next().is_none(), "ambiguous lock entry for {name}");
        assert_eq!(
            dependencies[name].as_str(),
            Some(format!("={version}").as_str()),
            "{name} must be pinned to usvg's version"
        );
        assert!(
            patterns.contains(&name),
            "{name} is missing from svg-renderer-family"
        );
        assert!(
            excludes.contains(&name),
            "{name} is missing from cargo-patch-and-minor exclusions"
        );
    }
    // unicode-linebreak is exact-pinned directly alongside usvg's text wrapper.
    let lb_version = packages
        .iter()
        .find(|package| package["name"].as_str() == Some("unicode-linebreak"))
        .and_then(|package| package["version"].as_str())
        .expect("missing lock entry for unicode-linebreak");
    assert_eq!(
        dependencies["unicode-linebreak"].as_str(),
        Some(format!("={lb_version}").as_str()),
        "unicode-linebreak must stay exact-pinned"
    );
    assert!(
        patterns.contains(&"unicode-linebreak"),
        "unicode-linebreak is missing from svg-renderer-family"
    );
    assert!(
        excludes.contains(&"unicode-linebreak"),
        "unicode-linebreak is missing from cargo-patch-and-minor exclusions"
    );
}

fn fixture() -> (toml::Value, toml::Value) {
    let manifest = format!(
        "[target.'cfg(any(target_os = \"macos\", target_os = \"linux\"))'.dependencies]\n{}",
        FAMILY
            .iter()
            .map(|&(name, version)| format!(
                "{name} = {{ version = \"={version}\", default-features = false{} }}\n",
                match name {
                    "merman" => ", features = [\"svg\", \"all-diagrams\", \"layout-cytoscape\"]",
                    "hayro" => ", features = [\"embed-fonts\", \"embed-cmaps\"]",
                    "resvg" | "usvg" => ", features = [\"text\"]",
                    _ => "",
                }
            ))
            .collect::<String>()
    );
    let lock = FAMILY
        .iter()
        .map(|&(name, version)| {
            format!("[[package]]\nname = \"{name}\"\nversion = \"{version}\"\n")
        })
        .collect::<String>();
    (
        toml::from_str(&manifest).unwrap(),
        toml::from_str(&lock).unwrap(),
    )
}

#[test]
fn unlocked_duplicate_or_missing_family_packages_fail_the_drift_guard() {
    let (manifest, lock) = fixture();
    contract(&manifest, &lock).unwrap();
    let mut unlocked = lock.clone();
    unlocked["package"][1]["version"] = "0.8.1".into();
    assert!(
        contract(&manifest, &unlocked)
            .unwrap_err()
            .contains("merman-core")
    );
    let mut duplicate = lock.clone();
    let other = duplicate["package"][0].clone();
    duplicate["package"].as_array_mut().unwrap().push(other);
    assert!(
        contract(&manifest, &duplicate)
            .unwrap_err()
            .contains("merman")
    );
    let mut missing = lock;
    missing["package"].as_array_mut().unwrap().pop();
    assert!(
        contract(&manifest, &missing)
            .unwrap_err()
            .contains("hayro-syntax")
    );
}

fn dependencies(value: &mut toml::Value) -> &mut toml::map::Map<String, toml::Value> {
    value["target"]["cfg(any(target_os = \"macos\", target_os = \"linux\"))"]["dependencies"]
        .as_table_mut()
        .unwrap()
}

#[test]
fn loose_pins_default_features_and_extra_adapters_fail_the_drift_guard() {
    let (manifest, lock) = fixture();
    let mut simd = manifest.clone();
    dependencies(&mut simd).get_mut("hayro").unwrap()["features"]
        .as_array_mut()
        .unwrap()
        .push("simd".into());
    assert!(contract(&simd, &lock).unwrap_err().contains("hayro"));
    let mut loose = manifest.clone();
    dependencies(&mut loose).get_mut("dugong").unwrap()["version"] = "0.8".into();
    assert!(contract(&loose, &lock).unwrap_err().contains("dugong"));
    let mut defaults = manifest.clone();
    dependencies(&mut defaults).get_mut("merman").unwrap()["default-features"] = true.into();
    assert!(
        contract(&defaults, &lock)
            .unwrap_err()
            .contains("defaults disabled")
    );
    for forbidden in ["png", "layout-elk", "math"] {
        let mut enabled = manifest.clone();
        dependencies(&mut enabled).get_mut("merman").unwrap()["features"]
            .as_array_mut()
            .unwrap()
            .push(forbidden.into());
        assert!(
            contract(&enabled, &lock)
                .unwrap_err()
                .contains("enable only")
        );
    }
    for name in ["resvg", "usvg"] {
        let mut system_fonts = manifest.clone();
        dependencies(&mut system_fonts).get_mut(name).unwrap()["features"]
            .as_array_mut()
            .unwrap()
            .push("system-fonts".into());
        assert!(
            contract(&system_fonts, &lock)
                .unwrap_err()
                .contains(&format!("{name} must enable only text"))
        );
    }
}

#[test]
fn split_svg_renderer_upgrade_fails_the_contract() {
    for name in ["resvg", "usvg"] {
        let (mut manifest, mut lock) = fixture();
        dependencies(&mut manifest).get_mut(name).unwrap()["version"] = "=0.48.1".into();
        let package = lock["package"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|package| package["name"].as_str() == Some(name))
            .unwrap();
        package["version"] = "0.48.1".into();
        assert!(contract(&manifest, &lock).unwrap_err().contains(name));
    }
}
