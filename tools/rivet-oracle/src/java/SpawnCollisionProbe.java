import com.google.gson.Gson;
import java.io.PrintWriter;
import java.lang.reflect.InvocationHandler;
import java.lang.reflect.Method;
import java.lang.reflect.Proxy;
import java.nio.charset.StandardCharsets;
import java.util.List;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.level.LevelReader;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.ScaffoldingBlock;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.shapes.CollisionContext;
import net.minecraft.world.phys.shapes.Shapes;
import net.minecraft.world.phys.shapes.VoxelShape;

/** Runs Paper's CollisionGetter defaults and BlockCollisions over a single populated cell. */
public final class SpawnCollisionProbe {
    private static final Gson JSON = new Gson();

    private record Terrain(BlockPos pos, BlockState state) implements InvocationHandler {
        LevelReader reader() {
            return (LevelReader) Proxy.newProxyInstance(LevelReader.class.getClassLoader(),
                new Class<?>[]{LevelReader.class}, this);
        }

        @Override
        public Object invoke(Object proxy, Method method, Object[] args) throws Throwable {
            return switch (method.getName()) {
                case "getChunkForCollisions" -> proxy;
                case "getBlockEntity" -> null;
                case "getBlockState" -> pos.equals(args[0]) ? state : Blocks.AIR.defaultBlockState();
                case "getEntityCollisions" -> List.of();
                default -> {
                    if (!method.isDefault()) throw new UnsupportedOperationException(method.toString());
                    yield InvocationHandler.invokeDefault(proxy, method, args);
                }
            };
        }
    }

    private record Case(String name, int state, int[] pos, Double height, boolean placement,
                        boolean singleton, boolean full, List<long[]> boxes, long[] test,
                        boolean free, boolean liquid, long[] cow, boolean cowFree, boolean cowLiquid) {}

    // Preserve the exact floats promoted into EntityType.getSpawnAABB and the epsilon boundaries.
    private static long[] bits(AABB box) {
        return new long[] {
            Double.doubleToRawLongBits(box.minX), Double.doubleToRawLongBits(box.minY),
            Double.doubleToRawLongBits(box.minZ), Double.doubleToRawLongBits(box.maxX),
            Double.doubleToRawLongBits(box.maxY), Double.doubleToRawLongBits(box.maxZ)
        };
    }

    private static void capture(PrintWriter out, String name, BlockState state, BlockPos pos,
                                AABB local, Double height, boolean placement) {
        var world = new Terrain(pos, state).reader();
        var context = placement ? CollisionContext.placementContext(null)
            : height == null ? CollisionContext.empty() : CollisionContext.positionContext(height);
        var shape = context.getCollisionShape(state, world, pos);
        var test = local.move(pos);
        boolean free = height == null && !placement ? world.noCollision(test)
            : !world.getBlockCollisionsFromContext(context, test).iterator().hasNext();
        var cow = EntityTypes.COW.getSpawnAABB(pos.getX() + 0.5, pos.getY(), pos.getZ() + 0.5);
        out.println(JSON.toJson(new Case(name, Block.getId(state), new int[]{pos.getX(), pos.getY(), pos.getZ()},
            height, placement, shape == Shapes.block(), Block.isShapeFullBlock(shape),
            shape.toAabbs().stream().map(SpawnCollisionProbe::bits).toList(), bits(test),
            free, world.containsAnyLiquid(test), bits(cow), world.noCollision(cow),
            world.containsAnyLiquid(cow))));
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        try (var out = new PrintWriter(args[0], StandardCharsets.UTF_8)) {
            var pos = new BlockPos(-17, 64, -15);
            var center = new AABB(0.4, 0.05, 0.4, 0.6, 0.10, 0.6);
            for (var block : List.of(Blocks.AIR, Blocks.WATER, Blocks.STONE, Blocks.OAK_STAIRS,
                    Blocks.OAK_FENCE, Blocks.CAULDRON, Blocks.SCAFFOLDING, Blocks.BAMBOO,
                    Blocks.SULFUR_SPIKE, Blocks.POINTED_DRIPSTONE, Blocks.POWDER_SNOW,
                    Blocks.SHULKER_BOX, Blocks.MOVING_PISTON)) {
                capture(out, block.toString(), block.defaultBlockState(), pos, center, null, false);
            }
            capture(out, "fence_above", Blocks.OAK_FENCE.defaultBlockState(), pos,
                new AABB(0.4, 1.1, 0.4, 0.6, 1.3, 0.6), null, false);
            capture(out, "stair_gap", Blocks.OAK_STAIRS.defaultBlockState(), pos,
                new AABB(0.1, 0.7, 0.8, 0.2, 0.8, 0.9), null, false);
            capture(out, "liquid_boundary", Blocks.WATER.defaultBlockState(), pos,
                new AABB(-1, 0, 0, 0, 1, 1), null, false);
            capture(out, "liquid_overlap", Blocks.WATER.defaultBlockState(), pos,
                new AABB(-1, 0, 0, 1.0E-8, 1, 1), null, false);
            for (double overlap : new double[]{0.0, 1.0E-7, 2.0E-7}) {
                var box = new AABB(1 - overlap, 0.25, 0.25, 1.5, 0.4, 0.75);
                for (var block : List.of(Blocks.STONE, Blocks.OAK_SLAB)) {
                    capture(out, block + "_overlap_" + overlap, block.defaultBlockState(),
                        BlockPos.ZERO, box, null, false);
                }
            }
            var scaffold = Blocks.SCAFFOLDING.defaultBlockState()
                .setValue(ScaffoldingBlock.DISTANCE, 1).setValue(ScaffoldingBlock.BOTTOM, true);
            for (double y : new double[]{-1.0E-5F, 0.0, 0.2, 1.0 - 1.0E-5F, 1.0}) {
                capture(out, "scaffold_y_" + y, scaffold, BlockPos.ZERO, center, y, false);
            }
            capture(out, "scaffold_placement", scaffold, BlockPos.ZERO, center, null, true);
            if (out.checkError()) throw new java.io.IOException("spawn collision capture failed");
        }
    }
}
