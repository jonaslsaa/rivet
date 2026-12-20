import ca.spottedleaf.concurrentutil.map.concurrent.longs.ConcurrentChainedLong2ReferenceHashTable;
import ca.spottedleaf.moonrise.patches.chunk_system.scheduling.ChunkHolderManager;
import ca.spottedleaf.moonrise.patches.chunk_system.scheduling.ChunkTaskScheduler;
import ca.spottedleaf.moonrise.patches.chunk_system.scheduling.NewChunkHolder;
import ca.spottedleaf.moonrise.patches.starlight.light.SWMRNibbleArray;
import com.google.gson.Gson;
import java.io.BufferedWriter;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.LinkedHashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.RegistryLayer;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.WorldGenRegion;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.tags.BlockTags;
import net.minecraft.tags.TagKey;
import net.minecraft.tags.TagLoader;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.LevelHeightAccessor;
import net.minecraft.world.level.LightLayer;
import net.minecraft.world.level.WorldDataConfiguration;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.FlowerBlock;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;
import net.minecraft.world.level.block.state.properties.DoubleBlockHalf;
import net.minecraft.world.level.block.state.properties.SlabType;
import net.minecraft.world.level.chunk.LightChunkGetter;
import net.minecraft.world.level.chunk.PalettedContainerFactory;
import net.minecraft.world.level.chunk.ProtoChunk;
import net.minecraft.world.level.chunk.UpgradeData;
import net.minecraft.world.level.chunk.status.ChunkPyramid;
import net.minecraft.world.level.chunk.status.ChunkStatus;
import net.minecraft.world.level.lighting.LevelLightEngine;

/** Paper 26.2 BlockState.canSurvive before placement, with the candidate separate
 * from the fluid-bearing state already at the target. Paper reads real palettes,
 * fluids and support shapes. For mushrooms, compare WorldGenRegion and
 * ServerLevel over the same Starlight nibbles, including invalidated light.
 * Light propagation and the live chunk scheduler are outside this probe. */
public final class RegionSurvivalProbe {
    // West and south reads cross chunk boundaries, including a negative x.
    private static final BlockPos POS = new BlockPos(0, 64, 15);
    private static final BlockPos BELOW = POS.below();
    private static final LevelHeightAccessor HEIGHT = LevelHeightAccessor.create(-64, 384);
    private record Cell(BlockPos pos, BlockState state) {}
    private record Light(int block, int sky) {}
    private record Input(BlockState candidate, List<Cell> cells, Light light) {}
    private record Result(int total, String block, int state, int[] pos, List<int[]> cells,
                          Light light, int raw, boolean survives) {}
    private record LightingInput(ChunkStatus status, boolean correct, boolean hasSky, Light light) {}
    private record LightingResult(int total, String block, int state, int[] pos, int below,
                                  String status, boolean light_correct, boolean has_sky, Light light,
                                  int region_raw, boolean region_survives, int live_raw, boolean live_survives) {}

    // Use Paper's inherited ServerLevel raw brightness, with the same published
    // chunk and engine as the region. Only storage access is supplied here.
    private static final class LiveLevel extends ServerLevel {
        private Region region;

        private LiveLevel() {
            super(null, null, null, null, null, null, false, 0L, List.of(), false,
                  null, null, null, null, null, null);
        }

        @Override public BlockState getBlockState(BlockPos pos) { return region.getBlockState(pos); }
        @Override public LevelLightEngine getLightEngine() { return region.getLightEngine(); }
    }

    private static final class Region extends WorldGenRegion {
        private Map<ChunkPos, ProtoChunk> chunks;
        private LevelLightEngine engine;
        private LiveLevel live;

        private Region() {
            super(null, null, null, null);
        }

        private static void set(Class<?> owner, Object object, String name, Object value) throws Exception {
            var field = owner.getDeclaredField(name);
            field.setAccessible(true);
            field.set(object, value);
        }

        static Region create(PalettedContainerFactory factory, boolean hasSky) throws Exception {
            // As in BlockEntityLifecycleProbe, bypass the ServerLevel-dependent constructor.
            var field = sun.misc.Unsafe.class.getDeclaredField("theUnsafe");
            field.setAccessible(true);
            var unsafe = (sun.misc.Unsafe) field.get(null);
            var region = (Region) unsafe.allocateInstance(Region.class);
            var step = ChunkPyramid.GENERATION_PYRAMID.getStepTo(ChunkStatus.FEATURES);
            set(WorldGenRegion.class, region, "writeRadius", step.blockStateWriteRadius());
            region.chunks = new HashMap<>();
            for (int x = -1; x <= 1; x++) {
                for (int z = -1; z <= 1; z++) {
                    var key = new ChunkPos(x, z);
                    var chunk = new ProtoChunk(key, UpgradeData.EMPTY, HEIGHT, factory, null);
                    chunk.setPersistedStatus(ChunkStatus.CARVERS);
                    region.chunks.put(key, chunk);
                }
            }

            // Starlight reads the last published chunk through ServerLevel.moonrise$getAnyChunkIfLoaded.
            // Give it a read-only lookup for the one chunk whose light the probe queries.
            var level = (LiveLevel) unsafe.allocateInstance(LiveLevel.class);
            level.region = region;
            region.live = level;
            set(Level.class, level, "minSectionY", HEIGHT.getMinSectionY());
            set(Level.class, level, "maxSectionY", HEIGHT.getMaxSectionY());
            var scheduler = (ChunkTaskScheduler) unsafe.allocateInstance(ChunkTaskScheduler.class);
            var manager = (ChunkHolderManager) unsafe.allocateInstance(ChunkHolderManager.class);
            var holder = (NewChunkHolder) unsafe.allocateInstance(NewChunkHolder.class);
            var holders = ConcurrentChainedLong2ReferenceHashTable.<NewChunkHolder>createWithCapacity(4, 0.25f);
            var center = region.getChunk(0, 0);
            set(NewChunkHolder.class, holder, "lastChunkCompletion",
                new NewChunkHolder.ChunkCompletion(center, ChunkStatus.LIGHT));
            holders.put(center.getPos().pack(), holder);
            set(ChunkHolderManager.class, manager, "chunkHolders", holders);
            set(ChunkTaskScheduler.class, scheduler, "chunkHolderManager", manager);
            set(ServerLevel.class, level, "chunkTaskScheduler", scheduler);
            region.engine = new LevelLightEngine(new LightChunkGetter() {
                @Override public ServerLevel getLevel() { return level; }
                @Override public ProtoChunk getChunkForLighting(int x, int z) { return region.getChunk(x, z); }
            }, true, hasSky);
            return region;
        }

        @Override
        public LevelLightEngine getLightEngine() {
            return engine;
        }

        private void publish(SWMRNibbleArray[] nibbles, BlockPos pos, int value) {
            var nibble = new SWMRNibbleArray();
            nibble.set(pos.getX(), pos.getY(), pos.getZ(), value);
            nibble.updateVisible();
            nibbles[HEIGHT.getSectionIndex(pos.getY()) + 1] = nibble;
            if (nibble.getVisible(pos.getX(), pos.getY(), pos.getZ()) != value) {
                throw new AssertionError("Failed to publish light at " + pos);
            }
        }

        void publishLight(BlockPos pos, Light light, ChunkStatus status, boolean correct) {
            var center = getChunk(0, 0);
            publish(center.starlight$getBlockNibbles(), pos, light.block());
            publish(center.starlight$getSkyNibbles(), pos, light.sky());
            center.setPersistedStatus(status);
            center.setLightCorrect(correct);
        }

        Light light(Light light) {
            var center = getChunk(0, 0);
            if (light == null) {
                center.setLightCorrect(false);
                center.setPersistedStatus(ChunkStatus.CARVERS);
                return null;
            }
            publishLight(POS, light, ChunkStatus.LIGHT, true);
            var observed = new Light(getBrightness(LightLayer.BLOCK, POS), getBrightness(LightLayer.SKY, POS));
            if (!observed.equals(light)) throw new AssertionError("Expected light input " + light + ", got " + observed);
            return observed;
        }

        @Override
        public ProtoChunk getChunk(int x, int z) {
            var chunk = chunks.get(new ChunkPos(x, z));
            if (chunk == null) throw new AssertionError("Outside FEATURES test region: " + x + "," + z);
            return chunk;
        }

        void put(BlockPos pos, BlockState state) {
            getChunk(pos.getX() >> 4, pos.getZ() >> 4).setBlockState(pos, state, 0);
            if (getBlockState(pos) != state) throw new AssertionError("Failed to set " + pos);
        }
    }

    private final List<Input> inputs = new ArrayList<>();
    private final BlockState air = Blocks.AIR.defaultBlockState();
    private final BlockState dirt = Blocks.DIRT.defaultBlockState();
    private final BlockState stone = Blocks.STONE.defaultBlockState();
    private final BlockState water = Blocks.WATER.defaultBlockState();
    private final BlockState flowing = water.setValue(BlockStateProperties.LEVEL, 1);
    private final BlockState falling = water.setValue(BlockStateProperties.LEVEL, 8);
    private final BlockState lava = Blocks.LAVA.defaultBlockState();
    private final BlockState slab = Blocks.OAK_SLAB.defaultBlockState();
    private final BlockState wetSlab = slab.setValue(BlockStateProperties.WATERLOGGED, true);
    private final BlockState topSlab = slab.setValue(BlockStateProperties.SLAB_TYPE, SlabType.TOP);

    private void add(BlockState candidate, BlockState below, Cell... extra) {
        var cells = new ArrayList<Cell>();
        cells.add(new Cell(BELOW, below));
        cells.addAll(List.of(extra));
        inputs.add(new Input(candidate, cells, null));
    }

    private Set<BlockState> supports(TagKey<Block> tag, BlockState... controls) {
        var states = new LinkedHashSet<BlockState>();
        for (var holder : BuiltInRegistries.BLOCK.getOrThrow(tag)) {
            states.add(holder.value().defaultBlockState());
        }
        if (states.isEmpty()) throw new AssertionError("Empty block tag " + tag);
        states.addAll(List.of(controls));
        return states;
    }

    private void cane() {
        var cane = Blocks.SUGAR_CANE.defaultBlockState();
        var mature = cane.setValue(BlockStateProperties.AGE_15, 15);
        for (var below : supports(BlockTags.SUPPORTS_SUGAR_CANE, stone, air, water,
                                  Blocks.FARMLAND.defaultBlockState(), cane, mature)) {
            add(cane, below);
            add(cane, below, new Cell(BELOW.west(), water));
        }
        for (var direction : Direction.Plane.HORIZONTAL) {
            for (var neighbor : List.of(water, flowing, falling, wetSlab, slab, lava,
                                        Blocks.FROSTED_ICE.defaultBlockState(), Blocks.ICE.defaultBlockState())) {
                add(mature, dirt, new Cell(BELOW.relative(direction), neighbor));
                add(mature, stone, new Cell(BELOW.relative(direction), neighbor));
            }
            add(cane, dirt, new Cell(POS.relative(direction), water));
            add(cane, dirt, new Cell(BELOW.relative(direction, 2), water));
        }
        add(cane, dirt, new Cell(BELOW.south().west(), water));
        add(cane, dirt, new Cell(POS, water));
        add(cane, dirt, new Cell(BELOW.below(), water));
        add(cane, dirt, new Cell(BELOW.north(), lava), new Cell(BELOW.west(), wetSlab));
    }

    private void vegetation() {
        var sand = Blocks.SAND.defaultBlockState();
        var clay = Blocks.CLAY.defaultBlockState();
        var farmland = Blocks.FARMLAND.defaultBlockState();
        for (var below : supports(BlockTags.SUPPORTS_VEGETATION, air, stone, sand, clay, farmland)) {
            for (var plant : List.of(Blocks.SHORT_GRASS, Blocks.FERN, Blocks.BUSH, Blocks.FIREFLY_BUSH,
                                     Blocks.PINK_PETALS, Blocks.WILDFLOWERS, Blocks.SWEET_BERRY_BUSH)) {
                add(plant.defaultBlockState(), below);
            }
            add(Blocks.SWEET_BERRY_BUSH.defaultBlockState().setValue(BlockStateProperties.AGE_3, 3), below);
        }
        for (var flower : BuiltInRegistries.BLOCK) {
            if (flower instanceof FlowerBlock && flower != Blocks.WITHER_ROSE) {
                for (var below : List.of(dirt, farmland, sand, stone, Blocks.SOUL_SAND.defaultBlockState())) {
                    add(flower.defaultBlockState(), below);
                }
            }
        }
        for (var below : supports(BlockTags.SUPPORTS_DRY_VEGETATION, air, stone, dirt, sand, clay, farmland)) {
            for (var plant : List.of(Blocks.DEAD_BUSH, Blocks.SHORT_DRY_GRASS, Blocks.TALL_DRY_GRASS)) {
                add(plant.defaultBlockState(), below);
            }
        }
        for (var below : supports(BlockTags.SUPPORTS_AZALEA, air, stone, sand, clay, farmland)) {
            add(Blocks.AZALEA.defaultBlockState(), below);
            add(Blocks.FLOWERING_AZALEA.defaultBlockState(), below);
        }
        for (var below : supports(BlockTags.SUPPORTS_WITHER_ROSE, air, stone, sand, clay, farmland)) {
            add(Blocks.WITHER_ROSE.defaultBlockState(), below);
        }
        for (var below : supports(BlockTags.OVERRIDES_MUSHROOM_LIGHT_REQUIREMENT, air, stone, dirt,
                                  Blocks.GLASS.defaultBlockState(), slab, topSlab, water)) {
            for (var mushroom : List.of(Blocks.BROWN_MUSHROOM, Blocks.RED_MUSHROOM)) {
                add(mushroom.defaultBlockState(), below);
                for (var light : List.of(new Light(0, 0), new Light(12, 0), new Light(0, 12),
                                         new Light(13, 12), new Light(12, 13), new Light(15, 0), new Light(0, 15))) {
                    inputs.add(new Input(mushroom.defaultBlockState(), List.of(new Cell(BELOW, below)), light));
                }
            }
        }
        for (var above : supports(BlockTags.UNSTABLE_BOTTOM_CENTER, air, stone, slab, topSlab,
                                  Blocks.OAK_FENCE.defaultBlockState(), Blocks.SOUL_SAND.defaultBlockState())) {
            for (var here : List.of(air, water, flowing, wetSlab, lava)) {
                add(Blocks.SPORE_BLOSSOM.defaultBlockState(), stone, new Cell(POS.above(), above), new Cell(POS, here));
            }
        }
        for (var plant : List.of(Blocks.TALL_GRASS, Blocks.LARGE_FERN, Blocks.LILAC, Blocks.PEONY,
                                 Blocks.ROSE_BUSH, Blocks.SUNFLOWER, Blocks.PITCHER_PLANT, Blocks.TALL_SEAGRASS)) {
            var lower = plant.defaultBlockState().setValue(BlockStateProperties.DOUBLE_BLOCK_HALF, DoubleBlockHalf.LOWER);
            var upper = lower.setValue(BlockStateProperties.DOUBLE_BLOCK_HALF, DoubleBlockHalf.UPPER);
            var other = plant == Blocks.LILAC ? Blocks.PEONY : Blocks.LILAC;
            for (var below : List.of(lower, upper, other.defaultBlockState(), dirt, air)) {
                add(upper, below);
            }
            if (plant != Blocks.TALL_SEAGRASS) {
                for (var below : List.of(air, stone, dirt, farmland, sand, clay, lower)) add(lower, below);
            }
        }
    }

    private void aquatic() {
        var fluids = List.of(air, water, flowing, water.setValue(BlockStateProperties.LEVEL, 7),
            falling, water.setValue(BlockStateProperties.LEVEL, 15), wetSlab, lava,
            Blocks.SEAGRASS.defaultBlockState(), Blocks.BUBBLE_COLUMN.defaultBlockState());
        for (var below : supports(BlockTags.SUPPORTS_LILY_PAD, stone, air, water, flowing, falling, wetSlab,
                                  lava, Blocks.PACKED_ICE.defaultBlockState(), Blocks.FROSTED_ICE.defaultBlockState())) {
            for (var here : fluids) add(Blocks.LILY_PAD.defaultBlockState(), below, new Cell(POS, here));
        }
        for (var below : supports(BlockTags.CANNOT_SUPPORT_SEAGRASS, stone, dirt, air, water, slab, topSlab,
                                  Blocks.OAK_FENCE.defaultBlockState(), Blocks.SOUL_SAND.defaultBlockState())) {
            for (var here : fluids) {
                add(Blocks.SEAGRASS.defaultBlockState(), below, new Cell(POS, here));
                add(Blocks.TALL_SEAGRASS.defaultBlockState(), below, new Cell(POS, here));
            }
        }
    }

    private void capture(Region region, BufferedWriter out) throws Exception {
        cane();
        vegetation();
        aquatic();
        for (var block : List.of(Blocks.MELON, Blocks.PUMPKIN, Blocks.TUFF, Blocks.POTENT_SULFUR)) {
            for (var state : block.getStateDefinition().getPossibleStates()) {
                for (var below : List.of(air, stone, water)) add(state, below);
            }
        }
        var gson = new Gson();
        for (var input : inputs) {
            var cells = new ArrayList<int[]>();
            for (var cell : input.cells()) {
                var pos = cell.pos();
                region.put(pos, cell.state());
                var fluid = region.getFluidState(pos);
                cells.add(new int[] {pos.getX(), pos.getY(), pos.getZ(), Block.getId(region.getBlockState(pos)),
                    BuiltInRegistries.FLUID.getId(fluid.getType()), fluid.getAmount()});
            }
            var state = input.candidate();
            var light = region.light(input.light());
            var result = new Result(inputs.size(), BuiltInRegistries.BLOCK.getKey(state.getBlock()).toString(),
                Block.getId(state), new int[] {POS.getX(), POS.getY(), POS.getZ()}, cells,
                light, region.getRawBrightness(POS, 0), state.canSurvive(region, POS));
            out.write(gson.toJson(result));
            out.write('\n');
            region.light(null);
            for (var cell : input.cells()) region.put(cell.pos(), air);
        }
    }

    private void captureLighting(Region skylit, Region skyless, BufferedWriter out) throws Exception {
        var pos = new BlockPos(8, 64, 8);
        var mushrooms = List.of(Blocks.RED_MUSHROOM, Blocks.BROWN_MUSHROOM);
        var cases = List.of(
            new LightingInput(ChunkStatus.FULL, false, true, new Light(7, 2)),
            new LightingInput(ChunkStatus.INITIALIZE_LIGHT, true, true, new Light(7, 2)),
            new LightingInput(ChunkStatus.LIGHT, true, true, new Light(7, 2)),
            new LightingInput(ChunkStatus.FULL, true, true, new Light(7, 2)),
            new LightingInput(ChunkStatus.FULL, true, true, new Light(12, 2)),
            new LightingInput(ChunkStatus.FULL, true, true, new Light(13, 2)),
            new LightingInput(ChunkStatus.FULL, true, true, new Light(7, 12)),
            new LightingInput(ChunkStatus.FULL, true, true, new Light(7, 13)),
            new LightingInput(ChunkStatus.FULL, true, true, new Light(7, 15)),
            new LightingInput(ChunkStatus.FULL, true, false, new Light(7, 15)),
            new LightingInput(ChunkStatus.FULL, true, false, new Light(13, 15)),
            new LightingInput(ChunkStatus.FULL, false, false, new Light(7, 15))
        );
        var gson = new Gson();
        for (var mushroom : mushrooms) {
            var state = mushroom.defaultBlockState();
            for (var input : cases) {
                var region = input.hasSky() ? skylit : skyless;
                // Install the blocks before publishing light so no relight is scheduled.
                region.light(null);
                region.put(pos.below(), stone);
                region.put(pos, state);
                region.publishLight(pos, input.light(), input.status(), input.correct());
                var chunk = region.getChunk(0, 0);
                var live = region.live;
                boolean survives = state.canSurvive(live, pos);
                // LevelChunk.postProcessGeneration uses this same neighbor traversal.
                var updated = Block.updateFromNeighbourShapes(state, live, pos);
                if (updated != (survives ? state : air)) {
                    throw new AssertionError("Unexpected mushroom shape update for " + input);
                }
                var result = new LightingResult(cases.size() * mushrooms.size(),
                    BuiltInRegistries.BLOCK.getKey(mushroom).toString(), Block.getId(state),
                    new int[] {pos.getX(), pos.getY(), pos.getZ()}, Block.getId(region.getBlockState(pos.below())),
                    chunk.getPersistedStatus().getName(), chunk.isLightCorrect(), input.hasSky(), input.light(),
                    region.getRawBrightness(pos, 0), state.canSurvive(region, pos),
                    live.getRawBrightness(pos, 0), survives);
                out.write(gson.toJson(result));
                out.write('\n');
            }
        }
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var packs = ServerPacksSource.createVanillaTrustedRepository();
        MinecraftServer.configurePackRepository(packs, WorldDataConfiguration.DEFAULT, true, false);
        try (var resources = new MultiPackResourceManager(PackType.SERVER_DATA, packs.openAllSelected());
             var out = Files.newBufferedWriter(Path.of(args[0]));
             var lighting = Files.newBufferedWriter(Path.of(args[1]))) {
            var layers = RegistryLayer.createRegistryAccess();
            var tags = TagLoader.loadTagsForExistingRegistries(resources, layers.getLayer(RegistryLayer.STATIC));
            var lookups = TagLoader.buildUpdatedLookups(layers.getAccessForLoading(RegistryLayer.WORLDGEN), tags);
            var worldgen = RegistryDataLoader.load(resources, lookups,
                RegistryDataLoader.WORLDGEN_REGISTRIES, Runnable::run).join();
            tags.forEach(pending -> pending.apply());
            var access = layers.replaceFrom(RegistryLayer.WORLDGEN, worldgen).compositeAccess().freeze();
            var factory = PalettedContainerFactory.create(access);
            var region = Region.create(factory, true);
            var probe = new RegionSurvivalProbe();
            probe.capture(region, out);
            probe.captureLighting(region, Region.create(factory, false), lighting);
        }
    }
}
