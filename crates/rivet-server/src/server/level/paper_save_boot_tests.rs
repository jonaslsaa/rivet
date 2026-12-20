//! Rebuild the boot inputs captured before Paper migration. Use the existing
//! launcher chunk fixture to supply the view required by the real boot path.
use super::{RegionBackedBootError, boot_level};
use crate::server::level::{generated_boot::BootSettingsError, test_support::write_view_chunks};
use rivet_nbt::{compound_tag::CompoundTag, nbt_io, tag::Tag, tag_parser::parse_compound_fully};
use rivet_registry::core::BlockPos;
use rivet_world::flag::feature_flags;
use std::{collections::BTreeMap, fs, path::Path};

#[derive(serde::Deserialize)]
struct Capture {
    case: String,
    level_data: String,
    settings: BTreeMap<String, String>,
    bukkit: bool,
    enabled: Vec<String>,
    disabled: Vec<String>,
    features: Vec<String>,
    spawn: [i32; 3],
    readable: bool,
    seed: Option<i64>,
    flat: Option<bool>,
}

fn captures() -> Vec<Capture> {
    include_str!("../../../../../tools/rivet-oracle/fixtures/paper-save-boot/boot.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn bukkit_metadata() -> String {
    let pack: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../../tools/rivet-oracle/fixtures/paper-save-boot/bukkit-pack.json"
    ))
    .unwrap();
    pack["metadata"].as_str().unwrap().to_owned()
}

fn write_metadata(root: &Path, input: &Capture) {
    let mut level = CompoundTag::new();
    let data = parse_compound_fully(&input.level_data).unwrap();
    level.put("Data".into(), Tag::Compound(data));
    nbt_io::write_compressed(&level, fs::File::create(root.join("level.dat")).unwrap()).unwrap();
    for (relative, snbt) in &input.settings {
        let path = root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let settings = parse_compound_fully(snbt).unwrap();
        nbt_io::write_compressed(&settings, fs::File::create(path).unwrap()).unwrap();
    }
    if input.bukkit {
        let pack = root.join("datapacks/bukkit");
        fs::create_dir_all(&pack).unwrap();
        fs::write(pack.join("pack.mcmeta"), bukkit_metadata()).unwrap();
    }
    fs::create_dir_all(root.join("dimensions/minecraft/overworld/region")).unwrap();
}

#[test]
fn paper_save_and_vanilla_import_match_java_through_read_only_boot() {
    let cases = captures();
    assert_eq!(
        cases
            .iter()
            .map(|row| row.case.as_str())
            .collect::<Vec<_>>(),
        ["world", "both", "missing_seed", "root", "launcher"]
    );
    for row in cases {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write_metadata(root, &row);
        write_view_chunks(&root.join("dimensions/minecraft/overworld/region"), &[]);
        let snapshot = || {
            [
                "level.dat",
                "datapacks/bukkit/pack.mcmeta",
                "data/minecraft/world_gen_settings.dat",
                "dimensions/minecraft/overworld/data/minecraft/world_gen_settings.dat",
            ]
            .map(|name| {
                let path = root.join(name);
                path.try_exists().unwrap().then(|| fs::read(path).unwrap())
            })
        };
        let before = snapshot();
        let result = boot_level(root);
        assert_eq!(snapshot(), before, "boot wrote metadata for {}", row.case);
        if !row.readable {
            assert!(
                matches!(result, Err(RegionBackedBootError::MissingSeed)),
                "{}",
                row.case
            );
            continue;
        }
        let world = result.unwrap_or_else(|error| panic!("{}: {error}", row.case));
        let [x, y, z] = row.spawn;
        assert_eq!(
            world.get_respawn_data().pos(),
            BlockPos::new(x, y, z),
            "{}",
            row.case
        );
        assert_eq!(world.seed(), row.seed.unwrap(), "{}", row.case);
        assert_eq!(world.is_flat(), row.flat.unwrap(), "{}", row.case);
        let config = world.boot_settings().unwrap().data_configuration();
        assert_eq!(
            config.data_packs().get_enabled(),
            row.enabled,
            "{}",
            row.case
        );
        assert_eq!(
            config.data_packs().get_disabled(),
            row.disabled,
            "{}",
            row.case
        );
        let mut features: Vec<_> = feature_flags::REGISTRY
            .to_names(config.enabled_features())
            .into_iter()
            .map(|id| id.to_string())
            .collect();
        features.sort();
        assert_eq!(features, row.features, "{}", row.case);
    }
}

fn assert_pack_refused(root: &Path) {
    assert!(matches!(
        boot_level(root),
        Err(RegionBackedBootError::BootSettings(
            BootSettingsError::PackAuthorityUnavailable(_)
        ))
    ));
}

// These are Rivet's resource-authority boundaries. Paper can write a new
// pack.mcmeta at startup and load plugin data. Read-only boot cannot do that.
#[test]
fn bukkit_pack_requires_the_generated_metadata_and_no_other_entries() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut input = captures().remove(0);
    input.bukkit = false;
    write_metadata(root, &input);
    assert_pack_refused(root); // file/bukkit enabled but absent
    let pack = root.join("datapacks/bukkit");
    fs::create_dir_all(&pack).unwrap();
    assert_pack_refused(root);
    let metadata = bukkit_metadata();
    let path = pack.join("pack.mcmeta");
    for malformed in [
        "{".to_owned(),
        "{}".to_owned(),
        metadata.replace("Bukkit", "Custom"),
        metadata.replacen("\"pack\":", "\"pack\": {}, \"pack\":", 1),
    ] {
        fs::write(&path, &malformed).unwrap();
        assert_pack_refused(root);
        assert_eq!(fs::read_to_string(&path).unwrap(), malformed);
    }
    fs::write(&path, metadata).unwrap();
    let resources = pack.join("data/custom/function");
    fs::create_dir_all(&resources).unwrap();
    fs::write(resources.join("test.mcfunction"), "say custom").unwrap();
    assert_pack_refused(root);
}

#[test]
fn metadata_only_bukkit_does_not_authorize_another_directory_or_archive() {
    for name in ["other/pack.mcmeta", "other.zip"] {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        write_metadata(root, &captures()[0]);
        let path = root.join("datapacks").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bukkit_metadata()).unwrap();
        assert_pack_refused(root);
    }
}

#[test]
fn malformed_or_contradictory_saved_pack_lists_cannot_authorize_boot() {
    let mut row = captures().remove(0);
    let original = row.level_data.clone();
    for invalid in [
        original.replace("Disabled:", "Missing:"),
        original.replace("Disabled:[", "Disabled:[\"file/bukkit\","),
        original.replace("\"file/bukkit\"", "\"file/bukkit\",\"file/bukkit\""),
    ] {
        let temp = tempfile::tempdir().unwrap();
        row.level_data = invalid;
        write_metadata(temp.path(), &row);
        assert_pack_refused(temp.path());
    }
}

#[cfg(unix)]
#[test]
fn bukkit_metadata_symlink_cannot_supply_pack_authority() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    write_metadata(root, &captures()[0]);
    let metadata = root.join("datapacks/bukkit/pack.mcmeta");
    let target = root.join("other.mcmeta");
    fs::rename(&metadata, &target).unwrap();
    std::os::unix::fs::symlink(target, metadata).unwrap();
    assert_pack_refused(root);
}
