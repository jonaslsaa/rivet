import com.google.gson.*;
import java.lang.reflect.Proxy;
import java.util.*;
import net.minecraft.SharedConstants;
import net.minecraft.core.*;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.WorldGenLevel;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;
import net.minecraft.world.level.levelgen.XoroshiroRandomSource;
import net.minecraft.world.level.material.Fluid;

/** Actual state.updateShape effects over controlled storage, never mocked block behavior. */
public final class BlockShapeBehaviorProbe {
    record Case(String name, BlockState state, Direction direction, BlockState neighbor, BlockState above, BlockState below) {}
    public static void main(String[] args) {
        var output = System.out; var errors = System.err;
        try {
            SharedConstants.tryDetectVersion(); Bootstrap.bootStrap();
            var packs = net.minecraft.server.packs.repository.ServerPacksSource.createVanillaTrustedRepository();
            net.minecraft.server.MinecraftServer.configurePackRepository(packs,
                new net.minecraft.world.level.WorldDataConfiguration(
                    new net.minecraft.world.level.DataPackConfig(List.of("vanilla"), List.of()),
                    net.minecraft.world.flag.FeatureFlags.DEFAULT_FLAGS), true, false);
            try (var resources = new net.minecraft.server.packs.resources.MultiPackResourceManager(
                    net.minecraft.server.packs.PackType.SERVER_DATA, packs.openAllSelected())) {
                var layers = net.minecraft.server.RegistryLayer.createRegistryAccess();
                net.minecraft.tags.TagLoader.loadTagsForExistingRegistries(resources,
                    layers.getLayer(net.minecraft.server.RegistryLayer.STATIC)).forEach(pending -> pending.apply());
                var cases = new ArrayList<Case>();
                var air = Blocks.AIR.defaultBlockState(); var dirt = Blocks.DIRT.defaultBlockState();
                for (Block fence : List.of(Blocks.OAK_FENCE,Blocks.NETHER_BRICK_FENCE))
                    for (boolean wet : new boolean[]{false,true}) for (Direction dir : Direction.values())
                        for (BlockState neighbor : List.of(air,Blocks.STONE.defaultBlockState(),Blocks.OAK_LEAVES.defaultBlockState(),
                                Blocks.PUMPKIN.defaultBlockState(),Blocks.SHULKER_BOX.defaultBlockState(),
                                Blocks.OAK_FENCE.defaultBlockState(),Blocks.NETHER_BRICK_FENCE.defaultBlockState(),
                                Blocks.OAK_FENCE_GATE.defaultBlockState(),Blocks.OAK_FENCE_GATE.defaultBlockState().setValue(FenceGateBlock.FACING,Direction.EAST)))
                            cases.add(new Case("structure_fence_"+Block.getId(fence.defaultBlockState())+"_"+wet+"_"+dir+"_"+Block.getId(neighbor),
                                fence.defaultBlockState().setValue(BlockStateProperties.WATERLOGGED,wet),dir,neighbor,air,dirt));
                for (Block torch : List.of(Blocks.TORCH,Blocks.SOUL_TORCH,Blocks.COPPER_TORCH,Blocks.REDSTONE_TORCH))
                    for (BlockState support : List.of(air,Blocks.STONE.defaultBlockState(),Blocks.OAK_FENCE.defaultBlockState(),Blocks.SOUL_SAND.defaultBlockState()))
                        cases.add(new Case("structure_torch_"+Block.getId(torch.defaultBlockState())+"_"+Block.getId(support),
                            torch.defaultBlockState(),Direction.DOWN,support,air,support));
                for (Block torch : List.of(Blocks.WALL_TORCH,Blocks.SOUL_WALL_TORCH,Blocks.COPPER_WALL_TORCH,Blocks.REDSTONE_WALL_TORCH))
                    for (Direction facing : Direction.Plane.HORIZONTAL) for (BlockState support : List.of(air,Blocks.STONE.defaultBlockState()))
                        cases.add(new Case("structure_wall_torch_"+Block.getId(torch.defaultBlockState())+"_"+facing+"_"+Block.getId(support),
                            torch.defaultBlockState().setValue(BlockStateProperties.HORIZONTAL_FACING,facing),facing.getOpposite(),support,air,dirt));
                for (Block rail : List.of(Blocks.RAIL,Blocks.POWERED_RAIL,Blocks.DETECTOR_RAIL,Blocks.ACTIVATOR_RAIL))
                    for (boolean wet : new boolean[]{false,true}) for (BlockState support : List.of(air,Blocks.STONE.defaultBlockState(),Blocks.OAK_FENCE.defaultBlockState()))
                        cases.add(new Case("structure_rail_"+Block.getId(rail.defaultBlockState())+"_"+wet+"_"+Block.getId(support),
                            rail.defaultBlockState().setValue(BlockStateProperties.WATERLOGGED,wet),Direction.DOWN,support,air,support));
                for (Direction facing : Direction.Plane.HORIZONTAL) for (Direction dir : Direction.values())
                    for (BlockState neighbor : List.of(air,Blocks.COBBLESTONE_WALL.defaultBlockState()))
                        cases.add(new Case("structure_gate_"+facing+"_"+dir+"_"+Block.getId(neighbor),
                            Blocks.OAK_FENCE_GATE.defaultBlockState().setValue(FenceGateBlock.FACING,facing).setValue(FenceGateBlock.IN_WALL,true),dir,neighbor,air,dirt));
                for (boolean wet : new boolean[]{false,true}) for (Direction dir : Direction.values())
                    cases.add(new Case("roots_"+wet+"_"+dir, Blocks.MANGROVE_ROOTS.defaultBlockState().setValue(BlockStateProperties.WATERLOGGED,wet), dir, air, air, dirt));
                for (boolean hanging : new boolean[]{false,true}) for (boolean wet : new boolean[]{false,true})
                    for (Block above : List.of(Blocks.MANGROVE_LEAVES,Blocks.OAK_LEAVES,Blocks.AIR))
                        for (Block below : List.of(Blocks.DIRT,Blocks.CLAY,Blocks.STONE)) {
                            var state = Blocks.MANGROVE_PROPAGULE.defaultBlockState()
                                .setValue(BlockStateProperties.HANGING,hanging).setValue(BlockStateProperties.WATERLOGGED,wet);
                            cases.add(new Case("propagule_"+hanging+"_"+wet+"_"+BuiltInRegistries.BLOCK.getKey(above)+"_"+BuiltInRegistries.BLOCK.getKey(below),
                                state,Direction.EAST,air,above.defaultBlockState(),below.defaultBlockState()));
                        }
                for (int waterLevel : new int[]{0,1,8}) for (Direction dir : new Direction[]{Direction.DOWN,Direction.UP,Direction.EAST})
                    for (BlockState neighbor : List.of(air, Blocks.WATER.defaultBlockState(),
                            Blocks.WATER.defaultBlockState().setValue(BlockStateProperties.LEVEL,1),
                            Blocks.MAGMA_BLOCK.defaultBlockState(),Blocks.SOUL_SAND.defaultBlockState()))
                        cases.add(new Case("water_"+waterLevel+"_"+dir+"_"+Block.getId(neighbor),
                            Blocks.WATER.defaultBlockState().setValue(BlockStateProperties.LEVEL,waterLevel),dir,neighbor,air,dirt));
                for (Direction dir : Direction.values()) {
                    cases.add(new Case("heart_"+dir, Blocks.CREAKING_HEART.defaultBlockState(),dir,air,air,dirt));
                    for (Block above : List.of(Blocks.AIR,Blocks.STONE,Blocks.OAK_LEAVES,Blocks.PALE_HANGING_MOSS))
                        for (Block below : List.of(Blocks.AIR,Blocks.PALE_HANGING_MOSS))
                            cases.add(new Case("hanging_moss_"+dir+"_"+BuiltInRegistries.BLOCK.getKey(above)+"_"+BuiltInRegistries.BLOCK.getKey(below),
                                Blocks.PALE_HANGING_MOSS.defaultBlockState(),dir,air,above.defaultBlockState(),below.defaultBlockState()));
                    for (boolean base : new boolean[]{false,true})
                        for (BlockState below : List.of(air,dirt,Blocks.PALE_MOSS_CARPET.defaultBlockState(),
                                Blocks.PALE_MOSS_CARPET.defaultBlockState().setValue(MossyCarpetBlock.BASE,false)))
                            for (BlockState neighbor : List.of(air,Blocks.STONE.defaultBlockState(),Blocks.OAK_LEAVES.defaultBlockState()))
                                cases.add(new Case("moss_carpet_"+dir+"_"+base+"_"+Block.getId(below)+"_"+Block.getId(neighbor),
                                    Blocks.PALE_MOSS_CARPET.defaultBlockState().setValue(MossyCarpetBlock.BASE,base),dir,neighbor,air,below));
                    for (var half : net.minecraft.world.level.block.state.properties.DoubleBlockHalf.values())
                        for (BlockState neighbor : List.of(air,dirt,Blocks.TALL_GRASS.defaultBlockState(),
                                Blocks.TALL_GRASS.defaultBlockState().setValue(DoublePlantBlock.HALF,net.minecraft.world.level.block.state.properties.DoubleBlockHalf.UPPER)))
                            cases.add(new Case("double_plant_"+dir+"_"+half+"_"+Block.getId(neighbor),
                                Blocks.TALL_GRASS.defaultBlockState().setValue(DoublePlantBlock.HALF,half),dir,neighbor,air,dirt));
                }
                for (boolean wet : new boolean[]{false,true}) for (Direction dir : Direction.values()) {
                    var lower=Blocks.SMALL_DRIPLEAF.defaultBlockState().setValue(BlockStateProperties.DOUBLE_BLOCK_HALF,
                        net.minecraft.world.level.block.state.properties.DoubleBlockHalf.LOWER);
                    var upper=lower.setValue(BlockStateProperties.DOUBLE_BLOCK_HALF,
                        net.minecraft.world.level.block.state.properties.DoubleBlockHalf.UPPER);
                    for (var half : net.minecraft.world.level.block.state.properties.DoubleBlockHalf.values())
                        for (BlockState below : List.of(air,dirt,Blocks.CLAY.defaultBlockState(),Blocks.STONE.defaultBlockState()))
                            for (BlockState neighbor : List.of(air,Blocks.STONE.defaultBlockState(),lower,upper)) {
                                var state=lower.setValue(BlockStateProperties.DOUBLE_BLOCK_HALF,half).setValue(BlockStateProperties.WATERLOGGED,wet);
                                cases.add(new Case("small_dripleaf_"+wet+"_"+dir+"_"+half+"_"+Block.getId(below)+"_"+Block.getId(neighbor),
                                    state,dir,neighbor,upper,below));
                            }
                    var head=Blocks.BIG_DRIPLEAF.defaultBlockState();var stem=Blocks.BIG_DRIPLEAF_STEM.defaultBlockState();
                    for (Direction facing : Direction.Plane.HORIZONTAL)
                        for (BlockState below : List.of(air,Blocks.CLAY.defaultBlockState(),stem,head))
                            for (BlockState neighbor : List.of(air,stem,head)) {
                                var state=head.setValue(BlockStateProperties.HORIZONTAL_FACING,facing).setValue(BlockStateProperties.WATERLOGGED,wet)
                                    .setValue(BlockStateProperties.TILT,net.minecraft.world.level.block.state.properties.Tilt.FULL);
                                cases.add(new Case("big_dripleaf_"+wet+"_"+dir+"_"+facing+"_"+Block.getId(below)+"_"+Block.getId(neighbor),
                                    state,dir,neighbor,air,below));
                            }
                    for (BlockState below : List.of(air,Blocks.CLAY.defaultBlockState(),stem,head))
                        for (BlockState above : List.of(air,stem,head))
                            for (BlockState neighbor : List.of(air,stem,head)) {
                                var state=stem.setValue(BlockStateProperties.HORIZONTAL_FACING,Direction.EAST).setValue(BlockStateProperties.WATERLOGGED,wet);
                                cases.add(new Case("big_dripleaf_stem_"+wet+"_"+dir+"_"+Block.getId(below)+"_"+Block.getId(above)+"_"+Block.getId(neighbor),
                                    state,dir,neighbor,above,below));
                            }
                }
                // Keep the original fixture order: falling blocks and vines were added last.
                for (Block falling : List.of(Blocks.SAND,Blocks.RED_SAND,Blocks.GRAVEL,Blocks.DRAGON_EGG,Blocks.ANVIL,Blocks.CHIPPED_ANVIL,Blocks.DAMAGED_ANVIL))
                    for (Direction dir : Direction.values())
                        cases.add(new Case("falling_"+BuiltInRegistries.BLOCK.getKey(falling)+"_"+dir, falling.defaultBlockState(),dir,air,air,dirt));
                for (var half : List.of(net.minecraft.world.level.block.state.properties.SlabType.BOTTOM,
                        net.minecraft.world.level.block.state.properties.SlabType.TOP)) {
                    var support = Blocks.OAK_SLAB.defaultBlockState().setValue(BlockStateProperties.SLAB_TYPE,half);
                    for (Direction dir : List.of(Direction.UP,Direction.EAST,Direction.DOWN))
                        cases.add(new Case("vine_up_slab_"+half+"_"+dir,
                            Blocks.VINE.defaultBlockState().setValue(BlockStateProperties.UP,true),dir,
                            dir == Direction.UP ? support : air,support,air));
                }
                // The two recorded fixtures partition this one corpus. With no filter, emit all cases.
                if (args.length > 0 && args[0].equals("--non-structure")) {
                    cases.removeIf(test -> test.name().startsWith("structure_"));
                } else if (args.length > 0) {
                    cases.removeIf(test -> !test.name().startsWith(args[0]));
                }
                for (var test : cases) {
                    var pos = new BlockPos(3,70,-5); var states = new HashMap<BlockPos,BlockState>();
                    states.put(pos,test.state()); states.put(pos.above(),test.above()); states.put(pos.below(),test.below());
                    states.put(pos.relative(test.direction()),test.neighbor());
                    var ticks = new JsonArray();
                    WorldGenLevel level = (WorldGenLevel) Proxy.newProxyInstance(WorldGenLevel.class.getClassLoader(),new Class<?>[]{WorldGenLevel.class},
                        (proxy,method,values) -> switch(method.getName()) {
                            case "getBlockState" -> states.getOrDefault((BlockPos)values[0],air);
                            case "getBlockEntity" -> null;
                            case "getFluidState" -> states.getOrDefault((BlockPos)values[0],air).getFluidState();
                            case "scheduleTick" -> {
                                var p=(BlockPos)values[0]; var tick=new JsonArray(); tick.add(p.getX());tick.add(p.getY());tick.add(p.getZ());
                                tick.add(values[1] instanceof Block b ? BuiltInRegistries.BLOCK.getKey(b).toString() : BuiltInRegistries.FLUID.getKey((Fluid)values[1]).toString());
                                tick.add((int)values[2]);ticks.add(tick);yield null;
                            }
                            default -> throw new UnsupportedOperationException(method.toString());
                        });
                    var random=new XoroshiroRandomSource(42);
                    var result=test.state().updateShape(level,level,pos,test.direction(),pos.relative(test.direction()),test.neighbor(),random);
                    var row=new JsonObject();row.addProperty("name",test.name());row.addProperty("state",Block.getId(test.state()));
                    row.addProperty("direction",test.direction().getSerializedName());row.addProperty("neighbor",Block.getId(test.neighbor()));
                    row.addProperty("above",Block.getId(test.above()));row.addProperty("below",Block.getId(test.below()));
                    row.addProperty("result",Block.getId(result));row.add("ticks",ticks);row.addProperty("next_long",random.nextLong());
                    if (test.name().contains("dripleaf") || test.name().startsWith("structure_torch_")
                            || test.name().startsWith("structure_wall_torch_") || test.name().startsWith("structure_rail_"))
                        row.addProperty("can_survive",test.state().canSurvive(level,pos));
                    output.println("BLOCK_SHAPE\t"+row);
                }
            }
        } catch(Throwable error) {error.printStackTrace(errors);System.exit(1);}
    }
}
