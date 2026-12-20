use std::collections::HashSet;

use rivet_nbt::compound_tag::CompoundTag;
use rivet_nbt::nbt_ops::NbtOps;
use rivet_nbt::tag::Tag;
use rivet_registry::Identifier;
use rivet_serialization::JsonOps;

use crate::item::{
    ABSOLUTE_MAX_STACK_SIZE, BUNDLE_MAX_ITEMS, BundleContents, CHARGED_PROJECTILES_MAX,
    CONTAINER_MAX_SIZE, ChargedProjectiles, DEFAULT_MAX_STACK_SIZE, DataComponentGetter,
    DataComponentMap, DataComponentPatch, DataComponentTypeId, DataComponentValue, Fraction,
    ItemContainerContents, ItemHolder, ItemId, ItemInstance, ItemProperties, ItemStack,
    ItemStackTemplate, ItemStackTypeAndComponentsKey, PatchedDataComponentMap, Rarity,
    bundle_contents_codec, charged_projectiles_codec, data_component_map_codec,
    data_component_patch_codec, item_container_contents_codec, item_stack_codec,
    item_stack_optional_codec, item_stack_template_codec, validate_components,
};

fn stone() -> ItemId {
    ItemId::from_name("minecraft:stone").expect("minecraft:stone must exist in generated registry")
}

fn granite() -> ItemId {
    ItemId::from_name("minecraft:granite")
        .expect("minecraft:granite must exist in generated registry")
}

fn bundle_item() -> ItemId {
    ItemId::from_name("minecraft:bundle")
        .expect("minecraft:bundle must exist in generated registry")
}

fn arrow() -> ItemId {
    ItemId::from_name("minecraft:arrow").expect("minecraft:arrow must exist in generated registry")
}

#[test]
fn every_generated_item_prototype_reloads_and_sanitizes_patches() {
    use rivet_registry::generated::registries::ITEM_COMPONENTS_BY_ID;
    let ops = JsonOps::INSTANCE;
    let patch_codec = data_component_patch_codec();
    for item in ItemId::iter() {
        let prototype = item.default_components();
        let (translation_key, set) = ITEM_COMPONENTS_BY_ID[usize::from(item.id())];
        let mut input: serde_json::Value = serde_json::from_str(set).unwrap();
        input["minecraft:item_name"] = serde_json::json!({"translate": translation_key});
        input["minecraft:item_model"] = serde_json::json!(item.name());
        let patch = patch_codec.parse(&ops, &input);
        let patch = patch.get_or_throw(item.to_string());
        assert_eq!(patch.len(), prototype.len(), "{item}");
        assert!(
            PatchedDataComponentMap::from_patch(prototype, patch)
                .as_patch()
                .is_empty(),
            "{item}"
        );
    }
}

#[test]
fn stack_codec_preserves_overrides_until_strict_validation() {
    let ops = JsonOps::INSTANCE;
    let codec = item_stack_codec();
    // Paper 0a99345, ItemStack.CODEC via codec.reencode: the input is
    // already canonical. The inherited durability affects validateStrict.
    let input = serde_json::json!({
        "id": "minecraft:diamond_sword",
        "count": 1,
        "components": {"minecraft:max_stack_size":64}
    });
    let parsed = codec.parse(&ops, &input);
    let stack = parsed.get_or_throw("stack override");
    assert_eq!(
        codec
            .encode_start(&ops, stack)
            .get_or_throw("encode override"),
        &input
    );
    assert!(stack.validate_strict().is_error());
}

#[test]
fn registry_seam_item_and_component_identity() {
    assert_eq!(ItemId::AIR.id(), 0);
    assert!(ItemId::AIR.is_air());
    assert_eq!(ItemId::AIR.name(), "minecraft:air");
    const { assert!(ItemId::COUNT > 1000) };

    let s = stone();
    assert!(!s.is_air());
    assert_eq!(ItemId::from_id(s.id()), Some(s));
    assert_eq!(
        ItemId::from_identifier(&Identifier::with_default_namespace("stone")),
        Some(s)
    );
    assert_eq!(ItemId::from_name("minecraft:nonexistent_item_xyz"), None);

    // ItemHolder uses identity equality based on ItemId.
    let h1 = ItemHolder::new(s);
    let h2 = ItemHolder::new(s);
    let h3 = ItemHolder::new(granite());
    assert_eq!(h1, h2);
    assert_ne!(h1, h3);

    // DataComponentTypeId registry lookup and transient/swap metadata.
    assert_eq!(
        DataComponentTypeId::from_name("minecraft:max_stack_size"),
        Some(DataComponentTypeId::MAX_STACK_SIZE)
    );
    assert_eq!(
        DataComponentTypeId::from_name("minecraft:damage"),
        Some(DataComponentTypeId::DAMAGE)
    );
    assert!(DataComponentTypeId::CREATIVE_SLOT_LOCK.is_transient());
    assert!(!DataComponentTypeId::MAX_STACK_SIZE.is_transient());
    assert!(DataComponentTypeId::DAMAGE.ignore_swap_animation());
    assert!(!DataComponentTypeId::CUSTOM_NAME.ignore_swap_animation());
}

#[test]
fn item_properties_defaults_and_durability_validator() {
    let map = ItemProperties::new()
        .stacks_to(16)
        .rarity(Rarity::Rare)
        .build_for(stone())
        .expect("valid stackable item");
    assert_eq!(map.get_i32(DataComponentTypeId::MAX_STACK_SIZE), Some(16));
    assert_eq!(
        map.get(DataComponentTypeId::RARITY),
        Some(&DataComponentValue::Rarity(Rarity::Rare))
    );

    // Valid durable item (max_stack_size == 1).
    let tool = ItemProperties::new()
        .durability(250)
        .build_for(stone())
        .expect("valid durable item");
    assert_eq!(tool.get_i32(DataComponentTypeId::MAX_STACK_SIZE), Some(1));
    assert_eq!(tool.get_i32(DataComponentTypeId::MAX_DAMAGE), Some(250));
    assert_eq!(tool.get_i32(DataComponentTypeId::DAMAGE), Some(0));

    // Controlled negative: durability + stackable (> 1) must be rejected.
    let err = ItemProperties::new()
        .durability(100)
        .stacks_to(16)
        .build_for(stone())
        .expect_err("durability + stackable must fail");
    assert!(err.contains("durability") || err.contains("damage"));
}

#[test]
fn data_component_map_ordering_composite_and_filter() {
    let mut base_b = DataComponentMap::builder();
    base_b
        .set(
            DataComponentTypeId::MAX_STACK_SIZE,
            DataComponentValue::Int(64),
        )
        .set(
            DataComponentTypeId::RARITY,
            DataComponentValue::Rarity(Rarity::Common),
        );
    let base = base_b.build().unwrap();

    // Insertion order is preserved deterministically.
    let keys: Vec<_> = base.key_set().into_iter().collect();
    assert_eq!(
        keys,
        vec![
            DataComponentTypeId::MAX_STACK_SIZE,
            DataComponentTypeId::RARITY
        ]
    );

    let mut overlay_b = DataComponentMap::builder();
    overlay_b
        .set(
            DataComponentTypeId::RARITY,
            DataComponentValue::Rarity(Rarity::Epic),
        )
        .set(
            DataComponentTypeId::CUSTOM_NAME,
            DataComponentValue::Text("Excalibur".to_string()),
        );
    let overlay = overlay_b.build().unwrap();

    let combined = DataComponentMap::composite(&base, &overlay);
    assert_eq!(combined.len(), 3);
    assert_eq!(
        combined.get(DataComponentTypeId::RARITY),
        Some(&DataComponentValue::Rarity(Rarity::Epic))
    );
    assert_eq!(
        combined.get(DataComponentTypeId::CUSTOM_NAME),
        Some(&DataComponentValue::Text("Excalibur".to_string()))
    );

    let filtered = combined.filter(|k| k != DataComponentTypeId::MAX_STACK_SIZE);
    assert_eq!(filtered.len(), 2);
    assert!(!filtered.has(DataComponentTypeId::MAX_STACK_SIZE));
}

#[test]
fn data_component_patch_display_split_and_forget() {
    let mut pb = DataComponentPatch::builder();
    pb.set(DataComponentTypeId::DAMAGE, DataComponentValue::Int(7))
        .remove(DataComponentTypeId::UNBREAKABLE)
        .set(
            DataComponentTypeId::CUSTOM_NAME,
            DataComponentValue::Text("Pick".to_string()),
        );
    let patch = pb.build();

    assert_eq!(patch.len(), 3);
    assert!(!patch.is_empty());
    assert_eq!(
        patch.get(DataComponentTypeId::DAMAGE),
        Some(Some(&DataComponentValue::Int(7)))
    );
    assert_eq!(patch.get(DataComponentTypeId::UNBREAKABLE), Some(None));
    assert_eq!(patch.get(DataComponentTypeId::LORE), None);

    // Paper's exact DataComponentPatch.toString() order & syntax.
    assert_eq!(
        patch.to_string(),
        "{minecraft:damage=>7, !minecraft:unbreakable, minecraft:custom_name=>Pick}"
    );

    let split = patch.split();
    assert_eq!(split.added.len(), 2);
    assert_eq!(split.removed.len(), 1);
    assert!(split.removed.contains(&DataComponentTypeId::UNBREAKABLE));

    let forgotten = patch.forget(|k| k == DataComponentTypeId::DAMAGE);
    assert_eq!(forgotten.len(), 2);
    assert_eq!(forgotten.get(DataComponentTypeId::DAMAGE), None);
}

#[test]
fn patched_map_normalization_cow_and_iteration_order() {
    let mut proto_b = DataComponentMap::builder();
    proto_b
        .set(
            DataComponentTypeId::MAX_STACK_SIZE,
            DataComponentValue::Int(64),
        )
        .set(
            DataComponentTypeId::RARITY,
            DataComponentValue::Rarity(Rarity::Common),
        )
        .set(DataComponentTypeId::REPAIR_COST, DataComponentValue::Int(0));
    let proto = proto_b.build().unwrap();

    let mut map = PatchedDataComponentMap::new(proto.clone());
    assert!(map.as_patch().is_empty());

    // Setting a value equal to prototype normalizes away (no patch entry).
    let prev = map.set(
        DataComponentTypeId::MAX_STACK_SIZE,
        DataComponentValue::Int(64),
    );
    assert_eq!(prev, Some(DataComponentValue::Int(64)));
    assert!(map.as_patch().is_empty());

    // Removing a component absent from prototype is a no-op.
    assert_eq!(map.remove(DataComponentTypeId::CUSTOM_NAME), None);
    assert!(map.as_patch().is_empty());

    // Copy-on-write isolation: mutating clone does not affect original.
    let mut cloned = map.copy();
    cloned.set(
        DataComponentTypeId::CUSTOM_NAME,
        DataComponentValue::Text("Named".to_string()),
    );
    cloned.remove(DataComponentTypeId::REPAIR_COST);
    assert!(!map.has(DataComponentTypeId::CUSTOM_NAME));
    assert!(map.has(DataComponentTypeId::REPAIR_COST));
    assert!(cloned.has(DataComponentTypeId::CUSTOM_NAME));
    assert!(!cloned.has(DataComponentTypeId::REPAIR_COST));
    assert_eq!(cloned.len(), 3);

    // Edge-ordering test: PatchedDataComponentMap emits patched non-removed entries
    // before unchanged prototype entries (matching Paper's PatchedDataComponentMap.iterator()).
    let iter_keys: Vec<_> = cloned
        .typed_iter()
        .into_iter()
        .map(|t| t.component_type)
        .collect();
    assert_eq!(
        iter_keys,
        vec![
            DataComponentTypeId::CUSTOM_NAME,
            DataComponentTypeId::MAX_STACK_SIZE,
            DataComponentTypeId::RARITY,
        ]
    );

    // Equality & java_hash_code agree with an independently constructed map.
    let rebuilt = PatchedDataComponentMap::from_patch(proto, &cloned.as_patch());
    assert_eq!(cloned, rebuilt);
    assert_eq!(cloned.java_hash_code(), rebuilt.java_hash_code());
}

#[test]
fn item_stack_empty_count_split_damage_and_matching() {
    let empty = ItemStack::empty();
    assert!(empty.is_empty());
    assert_eq!(empty.count(), 0);
    assert_eq!(empty.item_id(), ItemId::AIR);

    // Air with positive count is still empty and reports count 0.
    let air_stack = ItemStack::with_count(ItemId::AIR, 10);
    assert!(air_stack.is_empty());
    assert_eq!(air_stack.count(), 0);

    // Non-air with count <= 0 is empty and reports count 0, while set_count stores raw value.
    let mut stack = ItemStack::with_count(stone(), 5);
    assert!(!stack.is_empty());
    assert_eq!(stack.count(), 5);
    stack.set_count(-3);
    assert!(stack.is_empty());
    assert_eq!(stack.count(), 0);
    stack.set_count(10);
    assert_eq!(stack.count(), 10);

    // Split semantics.
    let split = stack.split(4);
    assert_eq!(split.count(), 4);
    assert_eq!(stack.count(), 6);
    let over_split = stack.split(99);
    assert_eq!(over_split.count(), 6);
    assert!(stack.is_empty());

    // Wrapping grow/shrink semantics.
    let mut wrap = ItemStack::with_count(stone(), i32::MAX);
    wrap.grow(1);
    assert!(wrap.is_empty()); // wrapped to i32::MIN <= 0

    // Damage & stackability semantics.
    let tool_proto = ItemProperties::new()
        .durability(10)
        .build_for(stone())
        .unwrap();
    let mut tool = ItemStack::from_holder(ItemHolder::with_components(stone(), tool_proto), 1);
    assert!(tool.is_damageable_item());
    assert!(!tool.is_damaged());
    assert!(!tool.is_stackable());
    assert_eq!(tool.max_damage(), 10);
    assert_eq!(tool.damage_value(), 0);

    tool.set_damage_value(9);
    assert!(tool.is_damaged());
    assert!(!tool.is_broken());
    assert!(tool.next_damage_will_break());

    // Clamped to max_damage when over-damaged.
    tool.set_damage_value(999);
    assert_eq!(tool.damage_value(), 10);
    assert!(tool.is_broken());

    // Matching & ItemStackTypeAndComponentsKey (count-independent).
    let mut a = ItemStack::with_count(stone(), 1);
    a.set(
        DataComponentTypeId::CUSTOM_NAME,
        DataComponentValue::Text("Rock".to_string()),
    );
    let mut b = ItemStack::with_count(stone(), 32);
    b.set(
        DataComponentTypeId::CUSTOM_NAME,
        DataComponentValue::Text("Rock".to_string()),
    );
    assert!(!ItemStack::matches(&a, &b)); // different counts
    assert!(ItemStack::is_same_item(&a, &b));
    assert!(ItemStack::is_same_item_same_components(&a, &b));

    let mut set = HashSet::new();
    set.insert(ItemStackTypeAndComponentsKey(a.clone()));
    assert!(set.contains(&ItemStackTypeAndComponentsKey(b.clone())));
    assert_eq!(
        ItemStack::hash_item_and_components(&a),
        ItemStack::hash_item_and_components(&b)
    );
}

#[test]
fn codecs_roundtrip_nbt_and_json() {
    let nbt_ops = NbtOps::instance();
    let json_ops = JsonOps::new(false);

    // 1. DataComponentMap codec omits transient components.
    let mut custom = CompoundTag::new();
    custom.put_int("level", 3);
    let mut map_b = DataComponentMap::builder();
    map_b
        .set(
            DataComponentTypeId::CUSTOM_DATA,
            DataComponentValue::CustomData(custom),
        )
        .set(
            DataComponentTypeId::MAX_STACK_SIZE,
            DataComponentValue::Int(16),
        )
        .set(
            DataComponentTypeId::CREATIVE_SLOT_LOCK,
            DataComponentValue::Unit,
        );
    let map = map_b.build().unwrap();

    let nbt_codec = data_component_map_codec::<NbtOps>();
    let encoded = nbt_codec
        .encode_start(&nbt_ops, &map)
        .result()
        .cloned()
        .expect("encode map");
    let decoded = nbt_codec
        .parse(&nbt_ops, &encoded)
        .result()
        .cloned()
        .expect("decode map");
    assert_eq!(decoded.len(), 2);
    assert!(!decoded.has(DataComponentTypeId::CREATIVE_SLOT_LOCK));
    assert_eq!(
        decoded.get_i32(DataComponentTypeId::MAX_STACK_SIZE),
        Some(16)
    );

    // 2. DataComponentPatch codec roundtrip with removals (`!`).
    let mut pb = DataComponentPatch::builder();
    pb.set(
        DataComponentTypeId::CUSTOM_NAME,
        DataComponentValue::Text("Hello".to_string()),
    )
    .remove(DataComponentTypeId::RARITY);
    let patch = pb.build();
    let patch_json_codec = data_component_patch_codec::<JsonOps>();
    let encoded_patch = patch_json_codec
        .encode_start(&json_ops, &patch)
        .result()
        .cloned()
        .expect("encode patch json");
    let decoded_patch = patch_json_codec
        .parse(&json_ops, &encoded_patch)
        .result()
        .cloned()
        .expect("decode patch json");
    assert_eq!(decoded_patch, patch);

    // 3. ItemStack codec and OPTIONAL_CODEC roundtrip.
    let mut stack = ItemStack::with_count(stone(), 12);
    stack.set(
        DataComponentTypeId::CUSTOM_NAME,
        DataComponentValue::Text("Cobble".to_string()),
    );
    let stack_nbt_codec = item_stack_codec::<NbtOps>();
    let enc_stack = stack_nbt_codec
        .encode_start(&nbt_ops, &stack)
        .result()
        .cloned()
        .expect("encode stack");
    let dec_stack = stack_nbt_codec
        .parse(&nbt_ops, &enc_stack)
        .result()
        .cloned()
        .expect("decode stack");
    assert!(ItemStack::matches(&stack, &dec_stack));

    // OPTIONAL_CODEC encodes empty as {} and decodes {} as EMPTY.
    let opt_codec = item_stack_optional_codec::<JsonOps>();
    let enc_empty = opt_codec
        .encode_start(&json_ops, &ItemStack::empty())
        .result()
        .cloned()
        .expect("encode empty optional");
    let dec_empty = opt_codec
        .parse(&json_ops, &enc_empty)
        .result()
        .cloned()
        .expect("decode empty optional");
    assert!(dec_empty.is_empty());
}

#[test]
fn recursive_components_container_bundle_and_projectiles() {
    let nbt_ops = NbtOps::instance();
    let json_ops = JsonOps::new(false);

    // ItemContainerContents preserves sparse slots and trims trailing empties.
    let s1 = ItemStack::with_count(stone(), 4);
    let s2 = ItemStack::with_count(granite(), 2);
    let container = ItemContainerContents::from_items(&[
        ItemStack::empty(),
        s1.clone(),
        ItemStack::empty(),
        s2.clone(),
        ItemStack::empty(),
    ])
    .expect("valid container");
    assert_eq!(container.slots().len(), 4);
    assert!(container.slots()[0].is_none());
    assert!(container.slots()[1].is_some());
    assert!(container.slots()[2].is_none());
    assert!(container.slots()[3].is_some());

    let container_codec = item_container_contents_codec::<NbtOps>();
    let enc = container_codec
        .encode_start(&nbt_ops, &container)
        .result()
        .cloned()
        .expect("encode container");
    let dec = container_codec
        .parse(&nbt_ops, &enc)
        .result()
        .cloned()
        .expect("decode container");
    assert_eq!(dec, container);

    // BundleContents exact Fraction weights (32/64 + 32/64 == 1).
    let half_stone = ItemStackTemplate::of_item_count(stone(), 32).unwrap();
    let half_granite = ItemStackTemplate::of_item_count(granite(), 32).unwrap();
    let full_bundle = BundleContents::try_new(vec![half_stone, half_granite]).unwrap();
    assert_eq!(full_bundle.weight(), Fraction::ONE);
    assert!(full_bundle.validate().is_success());

    // Nested bundle weight: 1/16 + inner_weight.
    let inner_item = ItemStackTemplate::of_item_count(stone(), 16).unwrap();
    let inner_bundle = BundleContents::try_new(vec![inner_item]).unwrap();
    let mut inner_pb = DataComponentPatch::builder();
    inner_pb.set(
        DataComponentTypeId::BUNDLE_CONTENTS,
        DataComponentValue::BundleContents(inner_bundle),
    );
    let nested_bundle_tmpl =
        ItemStackTemplate::try_new(bundle_item().holder(), 1, inner_pb.build()).unwrap();
    let outer_bundle = BundleContents::try_new(vec![nested_bundle_tmpl]).unwrap();
    // 1/16 + 16/64 = 1/16 + 4/16 = 5/16.
    assert_eq!(outer_bundle.weight(), Fraction::new(5, 16));
    assert!(outer_bundle.validate().is_success());

    let bundle_codec = bundle_contents_codec::<JsonOps>();
    let enc_b = bundle_codec
        .encode_start(&json_ops, &outer_bundle)
        .result()
        .cloned()
        .expect("encode bundle");
    let dec_b = bundle_codec
        .parse(&json_ops, &enc_b)
        .result()
        .cloned()
        .expect("decode bundle");
    assert_eq!(dec_b, outer_bundle);

    // ChargedProjectiles filters empties and roundtrips.
    let proj = ChargedProjectiles::of_non_empty(&[
        ItemStack::empty(),
        ItemStack::with_count(arrow(), 1),
        ItemStack::empty(),
    ]);
    assert_eq!(proj.len(), 1);
    assert!(proj.contains(arrow()));
    assert!(!proj.contains(stone()));

    let proj_codec = charged_projectiles_codec::<NbtOps>();
    let enc_p = proj_codec
        .encode_start(&nbt_ops, &proj)
        .result()
        .cloned()
        .expect("encode projectiles");
    let dec_p = proj_codec
        .parse(&nbt_ops, &enc_p)
        .result()
        .cloned()
        .expect("decode projectiles");
    assert_eq!(dec_p, proj);

    // ItemStackTemplate codec roundtrip.
    let tmpl = ItemStackTemplate::of_item_count(stone(), 5).unwrap();
    let tmpl_codec = item_stack_template_codec::<JsonOps>();
    let enc_t = tmpl_codec
        .encode_start(&json_ops, &tmpl)
        .result()
        .cloned()
        .expect("encode template");
    let dec_t = tmpl_codec
        .parse(&json_ops, &enc_t)
        .result()
        .cloned()
        .expect("decode template");
    assert_eq!(dec_t, tmpl);
}

#[test]
fn controlled_negative_validations_and_codec_rejections() {
    let nbt_ops = NbtOps::instance();
    let stack_codec = item_stack_codec::<NbtOps>();

    // 1. Air item rejected by ItemStack::CODEC.
    let mut air_tag = CompoundTag::new();
    air_tag.put_string("id", "minecraft:air");
    air_tag.put_int("count", 1);
    assert!(
        stack_codec
            .parse(&nbt_ops, &Tag::Compound(air_tag))
            .is_error()
    );

    // 2. Count outside 1..=99 rejected by ItemStack::CODEC.
    for bad_count in [0, -1, ABSOLUTE_MAX_STACK_SIZE + 1] {
        let mut tag = CompoundTag::new();
        tag.put_string("id", "minecraft:stone");
        tag.put_int("count", bad_count);
        assert!(
            stack_codec.parse(&nbt_ops, &Tag::Compound(tag)).is_error(),
            "count {bad_count} must be rejected"
        );
    }

    // 3. Unknown component and transient component rejected on decode.
    let map_codec = data_component_map_codec::<NbtOps>();
    let mut bad_map = CompoundTag::new();
    bad_map.put_int("minecraft:does_not_exist", 1);
    assert!(
        map_codec
            .parse(&nbt_ops, &Tag::Compound(bad_map))
            .is_error()
    );

    let mut transient_map = CompoundTag::new();
    transient_map.put(
        "minecraft:creative_slot_lock".to_string(),
        Tag::Compound(CompoundTag::new()),
    );
    assert!(
        map_codec
            .parse(&nbt_ops, &Tag::Compound(transient_map))
            .is_error()
    );

    // 4. Count exceeding max_stack_size rejected by validate_strict.
    let mut oversized = ItemStack::with_count(stone(), DEFAULT_MAX_STACK_SIZE + 1);
    assert!(oversized.validate_strict().is_error());
    oversized.set_count(DEFAULT_MAX_STACK_SIZE);
    assert!(oversized.validate_strict().is_success());

    // 5. Durability + stackable (> 1) rejected by validate_components.
    let mut bad_b = DataComponentMap::builder();
    bad_b
        .set(
            DataComponentTypeId::MAX_STACK_SIZE,
            DataComponentValue::Int(16),
        )
        .set(DataComponentTypeId::MAX_DAMAGE, DataComponentValue::Int(50))
        .set(DataComponentTypeId::DAMAGE, DataComponentValue::Int(1));
    let bad_components = bad_b.build().unwrap();
    assert!(validate_components(&bad_components).is_error());

    // 6. Over-capacity BundleContents (> 1 weight) rejected.
    let t1 = ItemStackTemplate::of_item_count(stone(), 64).unwrap();
    let t2 = ItemStackTemplate::of_item_count(granite(), 1).unwrap();
    let overfull = BundleContents::try_new(vec![t1.clone(), t2]).unwrap();
    assert!(overfull.validate().is_error());

    // 7. Bound limits enforced on container, bundle, and charged projectiles.
    assert!(ItemContainerContents::try_from_slots(vec![None; CONTAINER_MAX_SIZE + 1]).is_err());
    assert!(BundleContents::try_new(vec![t1.clone(); BUNDLE_MAX_ITEMS + 1]).is_err());
    assert!(ChargedProjectiles::try_new(vec![t1; CHARGED_PROJECTILES_MAX + 1]).is_err());

    // 8. ItemStackTemplate rejects air and non-positive count.
    assert!(
        ItemStackTemplate::try_new(ItemId::AIR.holder(), 1, DataComponentPatch::empty()).is_err()
    );
    assert!(ItemStackTemplate::of_item_count(stone(), 0).is_err());
}

#[test]
fn bundle_fraction_addition_reduces_before_overflow_and_reports_excessive_weight() {
    // 10 distinct prime stack sizes whose LCM (~4.0e18) fits in i64, even though
    // naive `a*d2 + b*d1` in i64 overflows before GCD reduction.
    let primes = [97, 89, 83, 79, 73, 71, 67, 61, 59, 53];
    let mut items = Vec::new();
    for p in primes {
        let mut pb = DataComponentPatch::builder();
        pb.set(
            DataComponentTypeId::MAX_STACK_SIZE,
            DataComponentValue::Int(p),
        );
        items.push(ItemStackTemplate::try_new(stone().holder(), 1, pb.build()).unwrap());
    }
    let bundle = BundleContents::try_new(items).unwrap();
    let w = bundle.weight_checked();
    assert!(w.is_success());
    assert!(bundle.validate().is_success());

    // More distinct primes push the exact reduced denominator past i64::MAX:
    // must return a DataResult error instead of panicking or wrapping.
    let more_primes = [97, 89, 83, 79, 73, 71, 67, 61, 59, 53, 47, 43];
    let mut overflow_items = Vec::new();
    for p in more_primes {
        let mut pb = DataComponentPatch::builder();
        pb.set(
            DataComponentTypeId::MAX_STACK_SIZE,
            DataComponentValue::Int(p),
        );
        overflow_items.push(ItemStackTemplate::try_new(stone().holder(), 1, pb.build()).unwrap());
    }
    let overflow_bundle = BundleContents::try_new(overflow_items).unwrap();
    assert!(overflow_bundle.weight_checked().is_error());
    assert!(overflow_bundle.validate().is_error());
}

#[test]
fn container_with_overweight_nested_bundle_round_trips() {
    // Paper's `BundleContents.CODEC` only enforces the 256-entry list bound,
    // not capacity <= 1; a container storing an overweight bundle must remain
    // readable after being saved.
    let t1 = ItemStackTemplate::of_item_count(stone(), 64).unwrap();
    let t2 = ItemStackTemplate::of_item_count(granite(), 1).unwrap();
    let overfull = BundleContents::try_new(vec![t1, t2]).unwrap();
    assert!(overfull.validate().is_error());

    let mut nested_patch = DataComponentPatch::builder();
    nested_patch.set(
        DataComponentTypeId::BUNDLE_CONTENTS,
        DataComponentValue::BundleContents(overfull.clone()),
    );
    let nested_bundle_tmpl =
        ItemStackTemplate::try_new(stone().holder(), 1, nested_patch.build()).unwrap();
    let container = ItemContainerContents::try_from_slots(vec![Some(nested_bundle_tmpl)]).unwrap();

    let mut outer = ItemStack::of(stone());
    outer.set(
        DataComponentTypeId::CONTAINER,
        DataComponentValue::Container(container),
    );

    let nbt_codec = item_stack_codec::<NbtOps>();
    let encoded_nbt = nbt_codec
        .encode_start(&NbtOps::instance(), &outer)
        .result()
        .cloned()
        .expect("encode container with overweight nested bundle to NBT");
    let decoded_nbt = nbt_codec
        .parse(&NbtOps::instance(), &encoded_nbt)
        .result()
        .cloned()
        .expect("decode container with overweight nested bundle from NBT");
    assert!(ItemStack::matches(&outer, &decoded_nbt));

    let json_ops = JsonOps::new(false);
    let json_codec = item_stack_codec::<JsonOps>();
    let encoded_json = json_codec
        .encode_start(&json_ops, &outer)
        .result()
        .cloned()
        .expect("encode container with overweight nested bundle to JSON");
    let decoded_json = json_codec
        .parse(&json_ops, &encoded_json)
        .result()
        .cloned()
        .expect("decode container with overweight nested bundle from JSON");
    assert!(ItemStack::matches(&outer, &decoded_json));
}

#[test]
fn patch_and_map_use_the_same_typed_component_codecs_in_json_and_nbt() {
    use DataComponentValue as Value;
    let input = serde_json::json!({
        "minecraft:lore": [{"text": "line", "color": "red"}],
        "minecraft:trim": {
            "material": {"asset_name": "diamond", "description": "Diamond"},
            "pattern": {"asset_id": "example:pattern", "description": "Test"}
        },
        "minecraft:pot_decorations": ["heart_pottery_sherd"],
        "minecraft:banner_patterns": [{"pattern": "rhombus", "color": "red"}],
        "minecraft:firework_explosion": {"shape": "star", "colors": [1, 2], "fade_colors": [3]},
        "minecraft:fireworks": {"explosions": [{"shape": "star", "colors": [1, 2]}]},
        "minecraft:suspicious_stew_effects": [{"duration": 30, "id": "speed"}]
    });
    let json = JsonOps::INSTANCE;
    let nbt = NbtOps::instance();
    let patch = data_component_patch_codec()
        .parse(&json, &input)
        .get_or_throw("JSON patch")
        .clone();
    let map = data_component_map_codec()
        .parse(&json, &input)
        .get_or_throw("JSON map")
        .clone();
    for (ty, value) in patch.iter() {
        assert_eq!(value, map.get(ty));
    }
    assert!(matches!(
        map.get(DataComponentTypeId::LORE),
        Some(Value::Lore(_))
    ));
    assert!(matches!(
        map.get(DataComponentTypeId::TRIM),
        Some(Value::Trim(_))
    ));
    assert!(matches!(
        map.get(DataComponentTypeId::POT_DECORATIONS),
        Some(Value::PotDecorations(_))
    ));
    assert!(matches!(
        map.get(DataComponentTypeId::BANNER_PATTERNS),
        Some(Value::BannerPatterns(_))
    ));
    assert!(matches!(
        map.get(DataComponentTypeId::SUSPICIOUS_STEW_EFFECTS),
        Some(Value::SuspiciousStewEffects(_))
    ));

    let patch_nbt = data_component_patch_codec()
        .encode_start(&nbt, &patch)
        .get_or_throw("NBT patch")
        .clone();
    let Tag::Compound(entries) = &patch_nbt else {
        panic!("patch should be a compound");
    };
    let explosion = entries
        .get_compound("minecraft:firework_explosion")
        .unwrap();
    for key in ["colors", "fade_colors"] {
        assert!(matches!(explosion.get(key), Some(Tag::List(_))));
    }
    let decoded_map = data_component_map_codec()
        .parse(&nbt, &patch_nbt)
        .get_or_throw("NBT map")
        .clone();
    assert_eq!(map, decoded_map);
    let map_nbt = data_component_map_codec()
        .encode_start(&nbt, &map)
        .get_or_throw("NBT map")
        .clone();
    let decoded_patch = data_component_patch_codec()
        .parse(&nbt, &map_nbt)
        .get_or_throw("NBT patch")
        .clone();
    assert!(HashSet::from([patch]).contains(&decoded_patch));
}

#[test]
fn raw_values_cannot_bypass_typed_patch_encoders() {
    for ty in [
        DataComponentTypeId::LORE,
        DataComponentTypeId::TRIM,
        DataComponentTypeId::POT_DECORATIONS,
        DataComponentTypeId::BANNER_PATTERNS,
        DataComponentTypeId::FIREWORK_EXPLOSION,
        DataComponentTypeId::FIREWORKS,
        DataComponentTypeId::SUSPICIOUS_STEW_EFFECTS,
    ] {
        let mut patch = DataComponentPatch::builder();
        patch.set(ty, DataComponentValue::RawJson(serde_json::json!(true)));
        let patch = patch.build();
        assert!(
            data_component_patch_codec()
                .encode_start(&JsonOps::INSTANCE, &patch)
                .is_error()
        );
    }
}

#[test]
fn tooltip_display_preserves_boolean_and_omits_empty_hidden_components() {
    let json_ops = JsonOps::new(false);
    let json_codec = item_stack_codec::<JsonOps>();
    let input = serde_json::json!({
        "id": "minecraft:stone",
        "count": 1,
        "components": {
            "minecraft:tooltip_display": {
                "hide_tooltip": true,
                "hidden_components": []
            }
        }
    });

    let decoded = json_codec
        .parse(&json_ops, &input)
        .result()
        .cloned()
        .expect("decode item with a typed tooltip display");
    let reencoded = json_codec
        .encode_start(&json_ops, &decoded)
        .result()
        .cloned()
        .expect("re-encode item with a typed tooltip display");

    assert_eq!(
        reencoded["components"]["minecraft:tooltip_display"]["hide_tooltip"],
        serde_json::Value::Bool(true)
    );
    // Paper 26.2 @ 0a99345, ItemStack.CODEC via codec.reencode on the input above.
    assert_eq!(
        serde_json::to_string(&reencoded).unwrap(),
        r#"{"id":"minecraft:stone","count":1,"components":{"minecraft:tooltip_display":{"hide_tooltip":true}}}"#
    );
}

#[test]
fn untyped_json_component_preserves_booleans_across_round_trip() {
    let json_ops = JsonOps::new(false);
    let json_codec = item_stack_codec::<JsonOps>();
    let input = serde_json::json!({
        "id": "minecraft:stone",
        "count": 1,
        "components": {
            "minecraft:use_effects": { "can_sprint": true }
        }
    });

    let decoded = json_codec
        .parse(&json_ops, &input)
        .result()
        .cloned()
        .expect("decode item with untyped JSON boolean component");
    let reencoded = json_codec
        .encode_start(&json_ops, &decoded)
        .result()
        .cloned()
        .expect("re-encode item with untyped JSON boolean component");

    assert_eq!(
        reencoded["components"]["minecraft:use_effects"]["can_sprint"],
        serde_json::Value::Bool(true)
    );
    assert_eq!(reencoded, input);
}

#[test]
fn styled_and_translated_item_names_round_trip_in_json_and_nbt() {
    let json_ops = JsonOps::new(false);
    let json_codec = item_stack_codec::<JsonOps>();

    // Styled JSON object custom_name + translated item_name + list form.
    let styled_json = serde_json::json!({
        "id": "minecraft:stone",
        "count": 1,
        "components": {
            "minecraft:custom_name": {
                "text": "Excalibur",
                "color": "gold",
                "italic": false
            },
            "minecraft:item_name": {
                "translate": "item.minecraft.stone"
            }
        }
    });
    let decoded = json_codec
        .parse(&json_ops, &styled_json)
        .result()
        .cloned()
        .expect("decode item with styled/translated names from JSON");
    let reencoded = json_codec
        .encode_start(&json_ops, &decoded)
        .result()
        .cloned()
        .expect("re-encode item with styled/translated names to JSON");
    assert_eq!(reencoded, styled_json);

    // Non-empty list form text component.
    let list_json = serde_json::json!({
        "id": "minecraft:stone",
        "count": 1,
        "components": {
            "minecraft:custom_name": ["Prefix ", {"text": "Blade", "bold": true}]
        }
    });
    let decoded_list = json_codec
        .parse(&json_ops, &list_json)
        .result()
        .cloned()
        .expect("decode item with list custom_name from JSON");
    let reencoded_list = json_codec
        .encode_start(&json_ops, &decoded_list)
        .result()
        .cloned()
        .expect("re-encode item with list custom_name to JSON");
    assert_eq!(
        reencoded_list,
        serde_json::json!({
            "id": "minecraft:stone",
            "count": 1,
            "components": {
                "minecraft:custom_name": {
                    "text": "Prefix ",
                    "extra": [{"text": "Blade", "bold": true}]
                }
            }
        })
    );
    let reparsed_list = json_codec
        .parse(&json_ops, &reencoded_list)
        .result()
        .cloned()
        .expect("re-parse canonical list custom_name");
    assert!(ItemStack::matches(&decoded_list, &reparsed_list));

    // NBT compound form for styled custom_name.
    let nbt_codec = item_stack_codec::<NbtOps>();
    let mut name_compound = CompoundTag::new();
    name_compound.put_string("text", "Excalibur");
    name_compound.put_string("color", "gold");
    name_compound.put_boolean("italic", false);
    let mut comps = CompoundTag::new();
    comps.put(
        "minecraft:custom_name".to_string(),
        Tag::Compound(name_compound),
    );
    let mut stack_tag = CompoundTag::new();
    stack_tag.put_string("id", "minecraft:stone");
    stack_tag.put_int("count", 1);
    stack_tag.put("components".to_string(), Tag::Compound(comps));
    let nbt_input = Tag::Compound(stack_tag);

    let decoded_nbt = nbt_codec
        .parse(&NbtOps::instance(), &nbt_input)
        .result()
        .cloned()
        .expect("decode item with styled NBT custom_name");
    let reencoded_nbt = nbt_codec
        .encode_start(&NbtOps::instance(), &decoded_nbt)
        .result()
        .cloned()
        .expect("re-encode item with styled NBT custom_name");
    assert_eq!(reencoded_nbt, nbt_input);

    // Empty list or bare number must still be rejected.
    let invalid_empty_list = serde_json::json!({
        "id": "minecraft:stone",
        "count": 1,
        "components": {
            "minecraft:custom_name": []
        }
    });
    assert!(json_codec.parse(&json_ops, &invalid_empty_list).is_error());
    let invalid_num = serde_json::json!({
        "id": "minecraft:stone",
        "count": 1,
        "components": {
            "minecraft:custom_name": 42
        }
    });
    assert!(json_codec.parse(&json_ops, &invalid_num).is_error());
}

#[test]
fn styled_nbt_item_name_exports_json_boolean_flags() {
    let nbt_codec = item_stack_codec::<NbtOps>();
    let json_codec = item_stack_codec::<JsonOps>();
    let json_ops = JsonOps::new(false);

    let mut name_compound = CompoundTag::new();
    name_compound.put_string("text", "Excalibur");
    name_compound.put_string("color", "gold");
    name_compound.put_boolean("italic", false);
    let mut comps = CompoundTag::new();
    comps.put(
        "minecraft:custom_name".to_string(),
        Tag::Compound(name_compound),
    );
    let mut root = CompoundTag::new();
    root.put_string("id", "minecraft:stone");
    root.put_int("count", 1);
    root.put("components".to_string(), Tag::Compound(comps));

    let decoded = nbt_codec
        .parse(&NbtOps, &Tag::Compound(root))
        .result()
        .cloned()
        .expect("decode styled NBT custom_name");

    let exported = json_codec
        .encode_start(&json_ops, &decoded)
        .result()
        .cloned()
        .expect("export styled NBT custom_name to JSON");
    let custom_name = &exported["components"]["minecraft:custom_name"];
    assert_eq!(custom_name["italic"], serde_json::Value::Bool(false));
    assert_eq!(
        custom_name["text"],
        serde_json::Value::String("Excalibur".into())
    );
    assert_eq!(
        custom_name["color"],
        serde_json::Value::String("gold".into())
    );

    // The exported JSON must be accepted by rivet-text's component codec as well as item_stack_codec.
    assert!(
        rivet_text::component_serialization::codec::<JsonOps>()
            .parse(&json_ops, custom_name)
            .result()
            .is_some()
    );
    let reparsed = json_codec
        .parse(&json_ops, &exported)
        .result()
        .cloned()
        .expect("re-parse exported JSON item");
    assert!(ItemStack::matches(&decoded, &reparsed));
}

#[test]
fn malformed_item_name_object_is_rejected() {
    let json_codec = item_stack_codec::<JsonOps>();
    let json_ops = JsonOps::new(false);

    let malformed_json = serde_json::json!({
        "id": "minecraft:stone",
        "count": 1,
        "components": {
            "minecraft:custom_name": {
                "type": "text"
            }
        }
    });
    assert!(
        json_codec.parse(&json_ops, &malformed_json).is_error(),
        "object with type=text but no text field must be rejected"
    );

    let nbt_codec = item_stack_codec::<NbtOps>();
    let mut bad_name = CompoundTag::new();
    bad_name.put_string("type", "text");
    let mut comps = CompoundTag::new();
    comps.put("minecraft:item_name".to_string(), Tag::Compound(bad_name));
    let mut root = CompoundTag::new();
    root.put_string("id", "minecraft:stone");
    root.put_int("count", 1);
    root.put("components".to_string(), Tag::Compound(comps));
    assert!(
        nbt_codec.parse(&NbtOps, &Tag::Compound(root)).is_error(),
        "NBT object with type=text but no text field must be rejected"
    );
}

#[test]
fn equivalent_untyped_components_match_and_hash_across_json_and_nbt() {
    let json_codec = item_stack_codec::<JsonOps>();
    let nbt_codec = item_stack_codec::<NbtOps>();
    let json_ops = JsonOps::new(false);

    let json_item = serde_json::json!({
        "id": "minecraft:stone",
        "count": 1,
        "components": {
            "minecraft:enchantment_glint_override": true,
            "minecraft:tooltip_display": {
                "hide_tooltip": true,
                "level": 3
            }
        }
    });

    let mut tooltip = CompoundTag::new();
    tooltip.put_boolean("hide_tooltip", true);
    tooltip.put_int("level", 3);
    let mut comps = CompoundTag::new();
    comps.put_boolean("minecraft:enchantment_glint_override", true);
    comps.put(
        "minecraft:tooltip_display".to_string(),
        Tag::Compound(tooltip),
    );
    let mut nbt_root = CompoundTag::new();
    nbt_root.put_string("id", "minecraft:stone");
    nbt_root.put_int("count", 1);
    nbt_root.put("components".to_string(), Tag::Compound(comps));

    let from_json = json_codec
        .parse(&json_ops, &json_item)
        .result()
        .cloned()
        .expect("decode JSON stack");
    let from_nbt = nbt_codec
        .parse(&NbtOps, &Tag::Compound(nbt_root))
        .result()
        .cloned()
        .expect("decode NBT stack");

    assert!(ItemStack::matches(&from_json, &from_nbt));
    assert!(ItemStack::is_same_item_same_components(
        &from_json, &from_nbt
    ));
    assert_eq!(
        ItemStack::hash_item_and_components(&from_json),
        ItemStack::hash_item_and_components(&from_nbt)
    );
}

#[test]
fn custom_item_prototype_defaults_survive_codec_round_trips() {
    let stone = ItemId::from_name("minecraft:stone").unwrap();
    let mut custom_proto_builder = DataComponentMap::builder();
    for (k, v) in stone.default_components().iter() {
        if k != DataComponentTypeId::REPAIR_COST {
            custom_proto_builder.set(k, v.clone());
        }
    }
    custom_proto_builder.set(
        DataComponentTypeId::CUSTOM_NAME,
        DataComponentValue::Text("Custom Default".into()),
    );
    let custom_proto = custom_proto_builder
        .build()
        .expect("valid custom prototype");
    let custom_holder = ItemHolder::with_components(stone, custom_proto);

    let stack =
        ItemStack::from_holder_and_patch(custom_holder.clone(), 3, &DataComponentPatch::empty());
    let tmpl = ItemStackTemplate::try_new(custom_holder, 3, DataComponentPatch::empty())
        .expect("build template with custom prototype");

    let json_ops = JsonOps::new(false);
    let stack_codec = item_stack_codec::<JsonOps>();
    let encoded_stack = stack_codec
        .encode_start(&json_ops, &stack)
        .result()
        .cloned()
        .expect("encode stack with custom prototype");
    let decoded_stack = stack_codec
        .parse(&json_ops, &encoded_stack)
        .result()
        .cloned()
        .expect("decode stack with custom prototype");
    assert_eq!(
        decoded_stack.get(DataComponentTypeId::CUSTOM_NAME),
        Some(&DataComponentValue::Text("Custom Default".into()))
    );
    assert!(!decoded_stack.has(DataComponentTypeId::REPAIR_COST));

    let tmpl_codec = item_stack_template_codec::<JsonOps>();
    let encoded_tmpl = tmpl_codec
        .encode_start(&json_ops, &tmpl)
        .result()
        .cloned()
        .expect("encode template with custom prototype");
    let decoded_tmpl = tmpl_codec
        .parse(&json_ops, &encoded_tmpl)
        .result()
        .cloned()
        .expect("decode template with custom prototype");
    assert_eq!(
        decoded_tmpl.get(DataComponentTypeId::CUSTOM_NAME),
        Some(&DataComponentValue::Text("Custom Default".into()))
    );
    assert!(!decoded_tmpl.has(DataComponentTypeId::REPAIR_COST));
}

#[test]
fn invalid_stored_item_damageable_and_stackable_is_rejected() {
    let json_ops = JsonOps::new(false);
    let container_codec = item_container_contents_codec::<JsonOps>();

    let invalid_container = serde_json::json!([
        {
            "slot": 0,
            "item": {
                "id": "minecraft:stone",
                "count": 1,
                "components": {
                    "minecraft:max_damage": 100,
                    "minecraft:max_stack_size": 16
                }
            }
        }
    ]);
    assert!(
        container_codec
            .parse(&json_ops, &invalid_container)
            .is_error(),
        "container containing an item with both max_damage and max_stack_size > 1 must fail decoding"
    );

    // Also rejected when nested inside an item stack's minecraft:container component.
    let stack_codec = item_stack_codec::<JsonOps>();
    let shulker_like = serde_json::json!({
        "id": "minecraft:stone",
        "count": 1,
        "components": {
            "minecraft:container": invalid_container
        }
    });
    assert!(stack_codec.parse(&json_ops, &shulker_like).is_error());
}

#[test]
fn structured_item_name_codec_is_cached_across_calls() {
    use crate::item::{decode_component_value, encode_component_value};
    use rivet_text::component_serialization::CODEC_BUILD_COUNT;

    let json_ops = JsonOps::new(false);
    let nbt_ops = NbtOps::instance();
    let styled_json = serde_json::json!({"text": "Blade", "italic": false});

    // Warm up the cache for JsonOps and NbtOps.
    let val = decode_component_value(DataComponentTypeId::CUSTOM_NAME, &json_ops, &styled_json)
        .result()
        .cloned()
        .expect("decode warm-up");
    let _ = encode_component_value(DataComponentTypeId::CUSTOM_NAME, &val, &nbt_ops)
        .result()
        .cloned()
        .expect("encode warm-up");
    let _ = val.java_hash_code();

    let count_after_warmup = CODEC_BUILD_COUNT.with(|c| c.get());
    for _ in 0..10 {
        let decoded =
            decode_component_value(DataComponentTypeId::CUSTOM_NAME, &json_ops, &styled_json)
                .result()
                .cloned()
                .expect("decode cached");
        let nbt_encoded =
            encode_component_value(DataComponentTypeId::CUSTOM_NAME, &decoded, &nbt_ops)
                .result()
                .cloned()
                .expect("encode cached nbt");
        let json_encoded =
            encode_component_value(DataComponentTypeId::CUSTOM_NAME, &decoded, &json_ops)
                .result()
                .cloned()
                .expect("encode cached json");
        let _ = decode_component_value(DataComponentTypeId::CUSTOM_NAME, &nbt_ops, &nbt_encoded)
            .result()
            .cloned()
            .expect("decode cached nbt");
        let _ = decode_component_value(DataComponentTypeId::CUSTOM_NAME, &json_ops, &json_encoded)
            .result()
            .cloned()
            .expect("decode cached json");
        let _ = decoded.java_hash_code();
    }
    let count_after_loop = CODEC_BUILD_COUNT.with(|c| c.get());
    assert_eq!(
        count_after_warmup, count_after_loop,
        "component_serialization::codec must be cached and not rebuilt per call"
    );
}

#[test]
fn equal_component_colors_hash_identically() {
    use crate::item::decode_component_value;
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let json_ops = JsonOps::new(false);
    let named_gold = serde_json::json!({"text": "Crown", "color": "gold"});
    let hex_gold = serde_json::json!({"text": "Crown", "color": "#FFAA00"});

    let val_named =
        decode_component_value(DataComponentTypeId::CUSTOM_NAME, &json_ops, &named_gold)
            .result()
            .cloned()
            .expect("decode named gold");
    let val_hex = decode_component_value(DataComponentTypeId::CUSTOM_NAME, &json_ops, &hex_gold)
        .result()
        .cloned()
        .expect("decode hex gold");

    assert_eq!(val_named, val_hex);
    let hash_of = |v: &DataComponentValue| {
        let mut h = DefaultHasher::new();
        v.hash(&mut h);
        h.finish()
    };
    assert_eq!(hash_of(&val_named), hash_of(&val_hex));
    assert_eq!(val_named.java_hash_code(), val_hex.java_hash_code());
}

#[test]
fn invalid_stored_item_damageable_and_stackable_fails_encode() {
    let stone = ItemId::from_name("minecraft:stone").expect("stone");
    let mut patch_builder = DataComponentPatch::builder();
    patch_builder.set(
        DataComponentTypeId::MAX_DAMAGE,
        DataComponentValue::Int(100),
    );
    patch_builder.set(
        DataComponentTypeId::MAX_STACK_SIZE,
        DataComponentValue::Int(16),
    );
    let invalid_tmpl = ItemStackTemplate::try_new(stone.holder(), 1, patch_builder.build())
        .expect("construct template");

    let json_ops = JsonOps::new(false);
    let tmpl_codec = item_stack_template_codec::<JsonOps>();
    assert!(
        tmpl_codec.encode_start(&json_ops, &invalid_tmpl).is_error(),
        "encoding a damageable + stackable ItemStackTemplate must fail fast"
    );

    let container =
        ItemContainerContents::try_from_slots(vec![Some(invalid_tmpl)]).expect("container");
    let container_codec = item_container_contents_codec::<JsonOps>();
    assert!(
        container_codec
            .encode_start(&json_ops, &container)
            .is_error(),
        "encoding a container holding a damageable + stackable item must fail fast"
    );
}

#[test]
fn nbt_array_type_overrides_are_not_collapsed() {
    use rivet_nbt::byte_array_tag::ByteArrayTag;
    use rivet_nbt::int_array_tag::IntArrayTag;
    use rivet_nbt::long_array_tag::LongArrayTag;

    let byte_arr = DataComponentValue::RawNbt(Tag::ByteArray(ByteArrayTag::new(vec![1, 2])));
    let int_arr = DataComponentValue::RawNbt(Tag::IntArray(IntArrayTag::new(vec![1, 2])));
    let long_arr = DataComponentValue::RawNbt(Tag::LongArray(LongArrayTag::new(vec![1, 2])));

    assert_ne!(byte_arr, int_arr);
    assert_ne!(int_arr, long_arr);
    assert_ne!(byte_arr, long_arr);

    let mut proto_builder = DataComponentMap::builder();
    proto_builder.set(DataComponentTypeId::CUSTOM_MODEL_DATA, byte_arr.clone());
    let proto = proto_builder.build().expect("valid prototype");

    let mut patched = PatchedDataComponentMap::new(proto);
    patched.set(DataComponentTypeId::CUSTOM_MODEL_DATA, int_arr.clone());
    assert_eq!(
        patched.get(DataComponentTypeId::CUSTOM_MODEL_DATA),
        Some(&int_arr),
        "IntArray override over ByteArray prototype must be preserved"
    );
    assert!(
        patched
            .as_patch()
            .get(DataComponentTypeId::CUSTOM_MODEL_DATA)
            .is_some(),
        "patch must retain type-changing NBT array override"
    );
}

#[test]
fn standard_prototype_template_preserves_explicit_default_patch_on_round_trip() {
    let stone = ItemId::from_name("minecraft:stone").expect("stone");
    let mut patch_builder = DataComponentPatch::builder();
    // 64 matches stone's standard MAX_STACK_SIZE default, but is explicitly patched on the template.
    patch_builder.set(
        DataComponentTypeId::MAX_STACK_SIZE,
        DataComponentValue::Int(64),
    );
    let tmpl = ItemStackTemplate::try_new(stone.holder(), 1, patch_builder.build())
        .expect("construct template");

    let json_ops = JsonOps::new(false);
    let tmpl_codec = item_stack_template_codec::<JsonOps>();
    let encoded = tmpl_codec
        .encode_start(&json_ops, &tmpl)
        .result()
        .cloned()
        .expect("encode template");
    let decoded = tmpl_codec
        .parse(&json_ops, &encoded)
        .result()
        .cloned()
        .expect("decode template");
    assert_eq!(decoded, tmpl);

    let container =
        ItemContainerContents::try_from_slots(vec![Some(tmpl.clone())]).expect("container");
    let container_codec = item_container_contents_codec::<JsonOps>();
    let enc_c = container_codec
        .encode_start(&json_ops, &container)
        .result()
        .cloned()
        .expect("encode container");
    let dec_c = container_codec
        .parse(&json_ops, &enc_c)
        .result()
        .cloned()
        .expect("decode container");
    assert_eq!(dec_c, container);
}
