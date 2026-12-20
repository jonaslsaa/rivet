//! Fold the per-item RegistryComponentsReport JSONs into a compact fixture.
//! Each vanilla model equals the item id. Separating out the translatable
//! name lets items with identical remaining components share a single set.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::registries::parse_strict;
use crate::reports::{SourceProvenance, sha256_hex, verify_live_pinned_source};

const FILE: &str = "item_components.json";
// This report was captured from a different clean build of the same Paper
// commit than registries.json. Only this fixture accepts that build's SHA.
const ITEM_REPORT_JAR_SHA256: &str =
    "35dbfdc5196caf324a85635bfa6e35a1f53b179416ea8f32799c9b44f4a28005";

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Item {
    translation_key: String,
    set: usize,
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Prototypes {
    items: BTreeMap<String, Item>,
    sets: Vec<Value>,
}

fn collect(reports: &Path) -> Result<Prototypes> {
    let directory = reports.join("minecraft/components/item");
    let mut paths = fs::read_dir(&directory)
        .with_context(|| format!("read {}", directory.display()))?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    let mut items = BTreeMap::new();
    let mut sets = Vec::new();
    let mut indices = BTreeMap::new();
    for path in paths {
        ensure!(
            path.extension().is_some_and(|s| s == "json"),
            "unexpected item report {path:?}"
        );
        let name = path
            .file_stem()
            .and_then(|s| s.to_str())
            .context("no item name")?;
        let id = format!("minecraft:{name}");
        let mut report = parse_strict(&fs::read_to_string(&path)?)?;
        let components = report
            .get_mut("components")
            .and_then(Value::as_object_mut)
            .with_context(|| format!("{id}: missing components"))?;
        ensure!(
            components.remove("minecraft:item_model") == Some(Value::String(id.clone())),
            "{id}: unexpected item model"
        );
        let name = components
            .remove("minecraft:item_name")
            .context("missing item_name")?;
        let translation_key = name
            .get("translate")
            .and_then(Value::as_str)
            .with_context(|| format!("{id}: expected translatable item name"))?;
        ensure!(
            name == serde_json::json!({"translate": translation_key}),
            "{id}: compound item name"
        );
        let set = *indices
            .entry(serde_json::to_string(components)?)
            .or_insert_with(|| {
                sets.push(Value::Object(std::mem::take(components)));
                sets.len() - 1
            });
        items.insert(
            id,
            Item {
                translation_key: translation_key.to_owned(),
                set,
            },
        );
    }
    ensure!(!items.is_empty(), "empty item component report");
    Ok(Prototypes { items, sets })
}

pub(crate) fn capture(reports: &Path, output: &Path, source: &SourceProvenance) -> Result<()> {
    verify_live_pinned_source(source)?;
    let data = collect(reports)?;
    let fixture = serde_json::json!({
        "source": source,
        "sha256": sha256_hex(&serde_json::to_vec(&data)?),
        "prototypes": data,
    });
    fs::write(
        output.join(FILE),
        format!("{}\n", serde_json::to_string_pretty(&fixture)?),
    )?;
    println!(
        "Captured {} item prototypes ({} component sets)",
        data.items.len(),
        data.sets.len()
    );
    Ok(())
}

fn load(output: &Path) -> Result<Prototypes> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Fixture {
        source: SourceProvenance,
        sha256: String,
        prototypes: Prototypes,
    }

    let path = output.join(FILE);
    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let fixture: Fixture = serde_json::from_value(parse_strict(&raw)?)?;
    ensure!(
        fixture.source.jar_sha256 == ITEM_REPORT_JAR_SHA256,
        "unverified item report source"
    );
    verify_live_pinned_source(&fixture.source)?;
    ensure!(
        fixture.sha256 == sha256_hex(&serde_json::to_vec(&fixture.prototypes)?),
        "item report digest mismatch"
    );
    Ok(fixture.prototypes)
}

pub(crate) fn verify(a: &Path, b: &Path, output: &Path) -> Result<()> {
    let first = collect(a)?;
    ensure!(
        first == collect(b)?,
        "two fresh item component reports differ"
    );
    ensure!(
        first == load(output)?,
        "item component report differs from committed fixture"
    );
    println!(
        "Verified {} item prototypes against two fresh --reports runs",
        first.items.len()
    );
    Ok(())
}

/// Emit in the dense protocol-id order validated by the registry generator.
pub(crate) fn render<'a>(
    output: &Path,
    names: impl ExactSizeIterator<Item = &'a str>,
) -> Result<String> {
    let data = load(output)?;
    ensure!(
        names.len() == data.items.len(),
        "item registry and component report sizes differ"
    );
    let mut out =
        String::from("\n// RegistryComponentsReport (data/reports/item_components.json).\n");
    for (i, set) in data.sets.iter().enumerate() {
        writeln!(
            out,
            "const ITEM_SET_{i}: &str = {:?};",
            serde_json::to_string(set)?
        )?;
    }
    out.push_str("/// Item name translation key and persistent components excluding item_name and item_model.\n");
    out.push_str("pub static ITEM_COMPONENTS_BY_ID: [(&str, &str); ITEM_BY_ID.len()] = [\n");
    for name in names {
        let item = data
            .items
            .get(name)
            .with_context(|| format!("missing item report for {name}"))?;
        ensure!(
            item.set < data.sets.len(),
            "missing component set for {name}"
        );
        writeln!(
            out,
            "    ({:?}, ITEM_SET_{}),",
            item.translation_key, item.set
        )?;
    }
    out.push_str("];\n");
    Ok(out)
}
