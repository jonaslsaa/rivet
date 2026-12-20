import com.google.gson.Gson;
import com.google.gson.JsonObject;
import com.mojang.serialization.Dynamic;
import io.papermc.paper.world.migration.WorldFolderMigration;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.List;
import java.util.Objects;
import java.util.concurrent.TimeUnit;
import net.minecraft.SharedConstants;
import net.minecraft.core.RegistryAccess;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.nbt.NbtAccounter;
import net.minecraft.nbt.NbtIo;
import net.minecraft.nbt.NbtOps;
import net.minecraft.resources.RegistryDataLoader;
import net.minecraft.server.Bootstrap;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.RegistryLayer;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.repository.Pack;
import net.minecraft.server.packs.repository.PackSource;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.tags.TagLoader;
import net.minecraft.util.Util;
import net.minecraft.world.flag.FeatureFlagSet;
import net.minecraft.world.flag.FeatureFlags;
import net.minecraft.world.level.DataPackConfig;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.dimension.LevelStem;
import net.minecraft.world.level.levelgen.FlatLevelSource;
import net.minecraft.world.level.levelgen.WorldGenSettings;
import net.minecraft.world.level.storage.LevelData;
import net.minecraft.world.level.storage.LevelResource;
import net.minecraft.world.level.storage.LevelStorageSource;
import net.minecraft.world.level.storage.LevelStorageSource.LevelStorageAccess;

/** Run in the producer's fresh Paper server directory. Only scratch worlds undergo migration. */
public final class PaperSaveBootProbe {
    private static final Gson GSON = new Gson();

    private static CompoundTag read(Path path) throws Exception {
        return NbtIo.readCompressed(path, NbtAccounter.uncompressedQuota());
    }

    private static Path settings(Path directory) {
        return WorldGenSettings.TYPE.id().withSuffix(".dat").resolveAgainst(directory.resolve(LevelResource.DATA.id()));
    }

    private static List<String> features(FeatureFlagSet flags) {
        return FeatureFlags.REGISTRY.toNames(flags).stream().map(Object::toString).sorted().toList();
    }

    private static void capturePack(Path directory, Pack pack) throws Exception {
        Path metadata = directory.resolve("pack.mcmeta");
        try (var entries = Files.list(directory); var resources = pack.open()) {
            if (!entries.toList().equals(List.of(metadata)) || !resources.getNamespaces(PackType.SERVER_DATA).isEmpty()) {
                throw new IllegalStateException("The server-generated Bukkit pack contains resources");
            }
        }
        var row = new JsonObject();
        row.addProperty("id", pack.getId());
        row.addProperty("required", pack.isRequired());
        row.addProperty("fixed", pack.isFixedPosition());
        row.addProperty("position", pack.getDefaultPosition().name());
        row.addProperty("auto", pack.getPackSource().shouldAddAutomatically());
        row.addProperty("feature_source", pack.getPackSource() == PackSource.FEATURE);
        row.add("features", GSON.toJsonTree(features(pack.getRequestedFeatures())));
        row.addProperty("metadata", Files.readString(metadata));
        Files.writeString(Path.of("bukkit-pack.json"), row + "\n");
    }

    private static JsonObject capture(LevelStorageAccess access, RegistryAccess registries) throws Exception {
        Path root = access.getLevelDirectory().path();
        var data = read(access.getLevelDirectory().dataFile()).getCompoundOrEmpty("Data");
        var saved = new CompoundTag();
        for (String key : List.of("DataVersion", "spawn", "DataPacks")) {
            saved.put(key, Objects.requireNonNull(data.get(key), key));
        }
        if (data.contains("enabled_features")) {
            saved.put("enabled_features", data.get("enabled_features"));
        }
        var row = new JsonObject();
        row.addProperty("case", access.getLevelId());
        row.addProperty("level_data", saved.toString());
        // Record the actual inputs before Paper migrates (and may delete) the root copy.
        var files = new JsonObject();
        for (Path path : List.of(settings(root), settings(access.getDimensionPath(Level.OVERWORLD)))) {
            if (Files.isRegularFile(path)) {
                files.addProperty(root.relativize(path).toString().replace('\\', '/'), read(path).toString());
            }
        }
        row.add("settings", files);
        var repository = ServerPacksSource.createPackRepository(access);
        var initial = LevelStorageSource.readDataConfig(new Dynamic<>(NbtOps.INSTANCE, data));
        var selected = MinecraftServer.configurePackRepository(repository, initial, false, false);
        row.addProperty("bukkit", repository.isAvailable("file/bukkit"));
        row.add("enabled", GSON.toJsonTree(selected.dataPacks().getEnabled()));
        row.add("disabled", GSON.toJsonTree(selected.dataPacks().getDisabled()));
        row.add("features", GSON.toJsonTree(features(selected.enabledFeatures())));

        WorldFolderMigration.migrateStartupWorld(access, registries, access.getLevelId(), LevelStem.OVERWORLD, Level.OVERWORLD);
        var spawn = LevelData.RespawnData.CODEC.parse(NbtOps.INSTANCE, data.get("spawn")).getOrThrow().pos();
        row.add("spawn", GSON.toJsonTree(List.of(spawn.getX(), spawn.getY(), spawn.getZ())));
        var settings = LevelStorageSource.readExistingSavedData(access, Level.OVERWORLD, registries, WorldGenSettings.TYPE);
        row.addProperty("readable", settings.isSuccess());
        settings.result().ifPresent(worldGen -> {
            row.addProperty("seed", worldGen.options().seed());
            row.addProperty("flat", worldGen.dimensions().overworld() instanceof FlatLevelSource);
        });
        return row;
    }

    public static void main(String[] args) throws Exception {
        var errors = System.err;
        Thread.currentThread().setUncaughtExceptionHandler((thread, error) -> error.printStackTrace(errors));
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var storage = LevelStorageSource.createDefault(Path.of(".").toAbsolutePath().normalize());
        try (var original = storage.validateAndCreateAccess("world");
             var out = Files.newBufferedWriter(Path.of("boot.jsonl"))) {
            var level = read(original.getLevelDirectory().dataFile());
            var repository = ServerPacksSource.createPackRepository(original);
            var initial = LevelStorageSource.readDataConfig(new Dynamic<>(NbtOps.INSTANCE, level.getCompoundOrEmpty("Data")));
            MinecraftServer.configurePackRepository(repository, initial, false, false);
            Path bukkit = original.getLevelPath(LevelResource.DATAPACK_DIR).resolve("bukkit");
            capturePack(bukkit, Objects.requireNonNull(repository.getPack("file/bukkit")));
            try (var resources = new MultiPackResourceManager(PackType.SERVER_DATA, repository.openAllSelected())) {
                var layers = RegistryLayer.createRegistryAccess();
                var lookups = TagLoader.buildUpdatedLookups(layers.getAccessForLoading(RegistryLayer.WORLDGEN),
                    TagLoader.loadTagsForExistingRegistries(resources, layers.getLayer(RegistryLayer.STATIC)));
                var worldgen = RegistryDataLoader.load(resources, lookups, RegistryDataLoader.WORLDGEN_REGISTRIES, Runnable::run).join();
                var registries = layers.replaceFrom(RegistryLayer.WORLDGEN, worldgen).compositeAccess();
                out.write(capture(original, registries) + "\n");

                Path source = settings(original.getDimensionPath(Level.OVERWORLD));
                // Exercise VanillaWorldMigration with a distinct root seed and a
                // present, malformed or absent dimension file. The launcher case
                // uses the bare repository before CraftBukkit creates its folder.
                for (String name : List.of("both", "missing_seed", "root", "launcher")) {
                    try (var access = storage.validateAndCreateAccess(name)) {
                        var copy = level.copy();
                        var packs = name.equals("both")
                            ? new DataPackConfig(DataPackConfig.DEFAULT.getEnabled(), List.of("file/bukkit"))
                            : DataPackConfig.DEFAULT;
                        copy.getCompoundOrEmpty("Data").put("DataPacks", DataPackConfig.CODEC.encodeStart(NbtOps.INSTANCE, packs).getOrThrow());
                        NbtIo.writeCompressed(copy, access.getLevelDirectory().dataFile());
                        if (!name.equals("launcher")) {
                            var folder = Files.createDirectories(access.getLevelPath(LevelResource.DATAPACK_DIR).resolve("bukkit"));
                            Files.copy(bukkit.resolve("pack.mcmeta"), folder.resolve("pack.mcmeta"));
                        }
                        Path dimension = Files.createDirectories(access.getDimensionPath(Level.OVERWORLD));
                        if (name.equals("both") || name.equals("missing_seed")) {
                            Path target = settings(dimension);
                            Files.createDirectories(target.getParent());
                            var current = read(source);
                            if (name.equals("missing_seed")) {
                                current.getCompoundOrEmpty("data").remove("seed");
                            }
                            NbtIo.writeCompressed(current, target);
                        }
                        var legacy = read(source);
                        legacy.getCompoundOrEmpty("data").putLong("seed", 42L);
                        Path root = settings(access.getLevelDirectory().path());
                        Files.createDirectories(root.getParent());
                        NbtIo.writeCompressed(legacy, root);
                        out.write(capture(access, registries) + "\n");
                    }
                }
            }
        } finally {
            Util.DIMENSION_DATA_IO_POOL.shutdownAndAwait(3, TimeUnit.SECONDS);
            Util.shutdownExecutors();
        }
    }
}
