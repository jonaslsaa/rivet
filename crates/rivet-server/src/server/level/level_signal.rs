//! SignalGetter.hasNeighborSignal for live block callbacks. Signal strengths
//! matter even for a binary receiver: getDirectSignalTo stops only at 15.
use super::{LiveNeighborServices, Result, ServerLevel, read, unavailable};
use rivet_registry::{
    block_state::BlockState,
    block_state_properties::BlockStateProperties as P,
    block_state_property::{Property, PropertyValue},
    core::{BlockPos, Direction},
    generated::block_properties::BlockPropertyId,
};
use rivet_world::level::block_shape_context::{ShapeGeometry, collision_geometry};

const TEST_BLOCK_MODE: Property = Property::from_id(BlockPropertyId::Mode3);

pub(super) fn has_neighbor_signal(
    level: &ServerLevel,
    services: &mut impl LiveNeighborServices,
    pos: BlockPos,
) -> Result<bool> {
    // SignalGetter uses DOWN, UP, NORTH, SOUTH, WEST, EAST, not UPDATE_ORDER.
    for direction in Direction::VALUES {
        let neighbor = pos.relative(&direction);
        let state = read(level, neighbor)?;
        let mut strength = signal(state, direction, false)?;
        if is_conductor(level, services, neighbor, state)? {
            for side in Direction::VALUES {
                let source = read(level, neighbor.relative(&side))?;
                let direct = signal(source, side, true)?;
                strength = strength.max(direct);
                if direct >= 15 {
                    break;
                }
            }
        }
        if strength > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

// BlockBehaviour.Properties defaults to isCollisionShapeFullBlock. Blocks
// overrides that predicate for these families, including the stained glass
// and both weathering copper collections.
fn is_conductor(
    level: &ServerLevel,
    services: &mut impl LiveNeighborServices,
    pos: BlockPos,
    state: BlockState,
) -> Result<bool> {
    match state.block().name() {
        "minecraft:soul_sand" | "minecraft:mud" => return Ok(true),
        "minecraft:glass"
        | "minecraft:tinted_glass"
        | "minecraft:tnt"
        | "minecraft:ice"
        | "minecraft:frosted_ice"
        | "minecraft:glowstone"
        | "minecraft:beacon"
        | "minecraft:redstone_block"
        | "minecraft:sea_lantern"
        | "minecraft:chorus_flower"
        | "minecraft:observer"
        | "minecraft:piston"
        | "minecraft:sticky_piston"
        | "minecraft:moving_piston"
        | "minecraft:bamboo"
        | "minecraft:scaffolding"
        | "minecraft:powder_snow"
        | "minecraft:pointed_dripstone"
        | "minecraft:sulfur_spike" => return Ok(false),
        name if state.is_in_tag("minecraft:leaves")
            || name.ends_with("_stained_glass")
            || name.ends_with("copper_grate")
            || name.ends_with("copper_bulb") =>
        {
            return Ok(false);
        }
        _ => {}
    }
    let shape = match collision_geometry(&state, &pos) {
        Some(shape) => shape,
        None => services
            .fluid_contextual_collision(level, pos, state)
            .map_err(unavailable)?,
    };
    Ok(shape == ShapeGeometry::block())
}

/// BlockBehaviour.getSignal delegates to ownSignal. getDirectSignal defaults
/// to zero. Bodies requiring an unported block entity or wire evaluation must
/// refuse the read rather than treating the source as unpowered.
fn signal(state: BlockState, direction: Direction, direct: bool) -> Result<i32> {
    let powered = || state.get_value(P::POWERED) == Some(PropertyValue::Bool(true));
    let faces = || {
        let facing = state
            .get_value(P::FACING)
            .or_else(|| state.get_value(P::HORIZONTAL_FACING));
        facing == Some(PropertyValue::Enum(direction.get_serialized_name()))
    };
    let power = || match state.get_value(P::POWER) {
        Some(PropertyValue::Int(value)) => value,
        _ => unreachable!("analog signal state has POWER"),
    };
    let name = state.block().name();
    let emits = match name {
        "minecraft:redstone_block" => !direct,
        "minecraft:target" | "minecraft:daylight_detector" if !direct => return Ok(power()),
        "minecraft:repeater" | "minecraft:observer" => powered() && faces(),
        "minecraft:redstone_torch" | "minecraft:redstone_wall_torch" => {
            let blocked = if name == "minecraft:redstone_torch" {
                direction == Direction::Up
            } else {
                faces()
            };
            (!direct || direction == Direction::Down)
                && !blocked
                && state.get_value(P::LIT) == Some(PropertyValue::Bool(true))
        }
        "minecraft:lectern" | "minecraft:detector_rail" => {
            (!direct || direction == Direction::Up) && powered()
        }
        "minecraft:sculk_sensor" | "minecraft:calibrated_sculk_sensor" => {
            if (!direct || direction == Direction::Up)
                && (name != "minecraft:calibrated_sculk_sensor" || !faces())
            {
                return Ok(power());
            }
            false
        }
        "minecraft:trapped_chest" if !direct || direction == Direction::Up => {
            return Err(unavailable("trapped chest open count"));
        }
        "minecraft:test_block"
            if state.get_value(TEST_BLOCK_MODE) != Some(PropertyValue::Enum("start")) =>
        {
            false
        }
        "minecraft:jukebox" | "minecraft:test_block" if !direct => {
            return Err(unavailable(format!("block entity signal for {name}")));
        }
        "minecraft:comparator" if powered() && faces() => {
            return Err(unavailable("comparator block entity output"));
        }
        "minecraft:redstone_wire" if direction != Direction::Down && power() != 0 => {
            return Err(unavailable("redstone wire signal and connections"));
        }
        _ if name == "minecraft:tripwire_hook" || state.is_in_tag("minecraft:lightning_rods") => {
            powered() && (!direct || faces())
        }
        _ if name == "minecraft:lever" || state.is_in_tag("minecraft:buttons") => {
            powered()
                && (!direct
                    || match state.get_value(P::ATTACH_FACE) {
                        Some(PropertyValue::Enum("ceiling")) => direction == Direction::Down,
                        Some(PropertyValue::Enum("floor")) => direction == Direction::Up,
                        _ => faces(),
                    })
        }
        _ if state.is_in_tag("minecraft:pressure_plates")
            && (!direct || direction == Direction::Up) =>
        {
            if state.has_property(P::POWER) {
                return Ok(power());
            }
            powered()
        }
        _ => false,
    };
    Ok(if emits { 15 } else { 0 })
}
