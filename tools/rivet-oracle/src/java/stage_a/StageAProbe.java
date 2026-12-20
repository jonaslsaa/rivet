package rivet.stagea;

import ca.spottedleaf.moonrise.patches.starlight.light.SWMRNibbleArray;
import com.google.gson.Gson;
import java.io.BufferedWriter;
import java.io.DataOutputStream;
import java.io.IOException;
import java.io.OutputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.security.DigestOutputStream;
import java.security.MessageDigest;
import java.security.NoSuchAlgorithmException;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Comparator;
import java.util.HexFormat;
import java.util.List;
import java.util.Map;
import java.util.Objects;
import java.util.TreeMap;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicReference;
import net.minecraft.core.registries.Registries;
import net.minecraft.nbt.CompoundTag;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.level.ChunkPos;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.chunk.ChunkAccess;
import net.minecraft.world.level.chunk.LevelChunk;
import net.minecraft.world.level.chunk.ProtoChunk;
import net.minecraft.world.level.chunk.status.ChunkStatus;
import org.bukkit.Bukkit;
import org.bukkit.craftbukkit.CraftWorld;
import org.bukkit.event.EventHandler;
import org.bukkit.event.Listener;
import org.bukkit.event.server.ServerLoadEvent;
import org.bukkit.event.world.WorldInitEvent;
import org.bukkit.plugin.java.JavaPlugin;

/**
 * MinecraftServer.initWorld fires WorldInitEvent just before setInitialSpawn.
 * Run here on the tick thread so even the origin is observed from EMPTY.
 * ServerChunkCache.getChunk schedules real Moonrise work and managed-blocks
 * until the requested status is available. Never infer a checkpoint from FULL.
 */
public final class StageAProbe extends JavaPlugin implements Listener {
    private static final Gson JSON = new Gson();
    private boolean captured;

    @Override
    public void onEnable() {
        Bukkit.getPluginManager().registerEvents(this, this);
    }

    @EventHandler
    public void onWorldInit(WorldInitEvent event) throws Exception {
        ServerLevel level = ((CraftWorld) event.getWorld()).getHandle();
        if (level.dimension() != Level.OVERWORLD) return;
        long seed = Long.parseLong(System.getProperty("rivet.seed"));
        if (captured || !Bukkit.isPrimaryThread() || level.getSeed() != seed
                || level.isFlat() || !level.worldGenSettings.options().generateStructures()) {
            throw new IllegalStateException("unexpected Stage A world or thread");
        }
        List<ChunkPos> matrix = new ArrayList<>();
        for (String pair : System.getProperty("rivet.matrix").split(";", -1)) {
            String[] parts = pair.split(",", -1);
            if (parts.length != 2) throw new IllegalArgumentException(pair);
            matrix.add(new ChunkPos(Integer.parseInt(parts[0]), Integer.parseInt(parts[1])));
        }
        matrix.sort(Comparator.comparingInt(ChunkPos::x).thenComparingInt(ChunkPos::z));
        if (matrix.isEmpty() || matrix.stream().distinct().count() != matrix.size()) {
            throw new IllegalArgumentException("empty or duplicate Stage A matrix");
        }
        try (BufferedWriter out = Files.newBufferedWriter(Path.of("stage-a.jsonl"))) {
            for (ChunkStatus status : ChunkStatus.getStatusList()) {
                if (status == ChunkStatus.LIGHT) {
                    finish(level, matrix, out);
                    break;
                }
                // Finish all writes in this wave before observing any target.
                // FEATURES in particular writes into neighbouring chunks.
                for (ChunkPos pos : matrix) {
                    level.getChunkSource().getChunk(pos.x(), pos.z(), status, true);
                }
                for (ChunkPos pos : matrix) {
                    ChunkAccess chunk = level.getChunkSource().getChunk(pos.x(), pos.z(), status, false);
                    if (chunk == null || !pos.equals(chunk.getPos()) || chunk.getPersistedStatus() != status) {
                        throw new IllegalStateException(pos + " requested " + status + " got "
                                + (chunk == null ? "missing" : chunk.getPersistedStatus()));
                    }
                    out.write(row(level, chunk, status));
                    out.newLine();
                }
                out.flush();
            }
        }
        captured = true;
    }

    private record Key(ChunkPos pos, ChunkStatus stage) {}

    private static void finish(ServerLevel level, List<ChunkPos> matrix, BufferedWriter out) throws Exception {
        var rows = new ConcurrentHashMap<Key, String>();
        var failure = new AtomicReference<Exception>();
        StageAAgent.listener = object -> {
            ProtoChunk proto = (ProtoChunk) object;
            ChunkStatus status = proto.getPersistedStatus();
            if ((status != ChunkStatus.LIGHT && status != ChunkStatus.SPAWN)
                    || !matrix.contains(proto.getPos())) return;
            try {
                // ChunkStep and ChunkUpgradeGenericStatusTask can both publish
                // the same SPAWN status. The observations must agree.
                Key key = new Key(proto.getPos(), status);
                String value = row(level, proto, status);
                String old = rows.putIfAbsent(key, value);
                if (old != null && !old.equals(value)) throw new IllegalStateException("changed " + key);
            } catch (Exception e) {
                failure.compareAndSet(null, e);
            }
        };
        try {
            for (ChunkPos pos : matrix) {
                var chunk = level.getChunkSource().getChunk(pos.x(), pos.z(), ChunkStatus.FULL, true);
                rows.put(new Key(pos, ChunkStatus.FULL), row(level, chunk, ChunkStatus.FULL));
            }
        } finally {
            StageAAgent.listener = null;
        }
        if (failure.get() != null) throw failure.get();
        for (var status : List.of(ChunkStatus.LIGHT, ChunkStatus.SPAWN, ChunkStatus.FULL)) {
            for (var pos : matrix) {
                Key key = new Key(pos, status);
                out.write(Objects.requireNonNull(rows.get(key), "missing " + key));
                out.newLine();
            }
        }
    }

    private static String row(ServerLevel level, ChunkAccess chunk, ChunkStatus status) throws IOException {
        Map<String, Object> row = new TreeMap<>();
        row.put("seed", level.getSeed());
        row.put("x", chunk.getPos().x());
        row.put("z", chunk.getPos().z());
        row.put("stage", status.getName());
        row.put("fields", fields(level, chunk, status));
        return JSON.toJson(row);
    }

    @EventHandler
    public void onLoad(ServerLoadEvent event) {
        if (captured) getLogger().info("RIVET_STAGE_A_COMPLETE");
        // Normal shutdown flushes the actual FULL region files. The harness
        // must read those files after the process exits, including on twins.
        Bukkit.shutdown();
    }

    @FunctionalInterface
    private interface Encode {
        void write(DataOutputStream out) throws IOException;
    }

    private static String digest(Encode encode) throws IOException {
        try {
            MessageDigest hash = MessageDigest.getInstance("SHA-256");
            try (var out = new DataOutputStream(new DigestOutputStream(OutputStream.nullOutputStream(), hash))) {
                encode.write(out);
            }
            return HexFormat.of().formatHex(hash.digest());
        } catch (NoSuchAlgorithmException e) {
            throw new AssertionError(e);
        }
    }

    private static String light(SWMRNibbleArray[] arrays) throws IOException {
        return digest(out -> {
            for (var array : arrays) {
                var saved = array.getSaveState();
                out.writeInt(saved == null ? -1 : saved.state);
                if (saved != null && saved.data != null) out.write(saved.data);
            }
        });
    }

    private static Map<String, Object> fields(ServerLevel level, ChunkAccess chunk, ChunkStatus stage)
            throws IOException {
        Map<String, Object> fields = new TreeMap<>();
        fields.put("min_y", chunk.getMinY());
        fields.put("height", chunk.getHeight());
        if (stage == ChunkStatus.FULL) {
            if (!(chunk instanceof LevelChunk) || level.getChunkSource().getChunkNow(
                    chunk.getPos().x(), chunk.getPos().z()) != chunk) {
                throw new IllegalStateException("FULL chunk has no canonical owner");
            }
            return fields;
        }
        ProtoChunk proto = (ProtoChunk) chunk;
        var structures = level.registryAccess().lookupOrThrow(Registries.STRUCTURE);
        if (stage.isOrAfter(ChunkStatus.STRUCTURE_STARTS)) {
            Map<String, Object> starts = new TreeMap<>();
            chunk.getAllStarts().forEach((key, start) -> starts.put(
                    Objects.requireNonNull(structures.getKey(key)).toString(),
                    List.of(start.isValid(), start.getReferences(), start.getPieces().size())));
            fields.put("starts", starts);
        }
        if (stage.isOrAfter(ChunkStatus.STRUCTURE_REFERENCES)) {
            Map<String, long[]> references = new TreeMap<>();
            chunk.getAllReferences().forEach((key, values) -> {
                long[] ids = values.toLongArray();
                Arrays.sort(ids);
                references.put(Objects.requireNonNull(structures.getKey(key)).toString(), ids);
            });
            fields.put("references", references);
        }
        if (stage.isOrAfter(ChunkStatus.BIOMES)) {
            fields.put("biomes", digest(out -> {
                for (var section : chunk.getSections()) {
                    for (int y = 0; y < 4; y++) for (int z = 0; z < 4; z++) for (int x = 0; x < 4; x++) {
                        out.writeUTF(section.getNoiseBiome(x, y, z).unwrapKey().orElseThrow().identifier().toString());
                    }
                }
            }));
        }
        if (stage.isOrAfter(ChunkStatus.NOISE)) {
            fields.put("blocks", digest(out -> {
                for (var section : chunk.getSections()) {
                    for (int y = 0; y < 16; y++) for (int z = 0; z < 16; z++) for (int x = 0; x < 16; x++) {
                        out.writeInt(Block.getId(section.getBlockState(x, y, z)));
                    }
                }
            }));
            Map<String, String> heightmaps = new TreeMap<>();
            for (var entry : chunk.getHeightmaps()) {
                heightmaps.put(entry.getKey().getSerializationKey(), digest(out -> {
                    for (long word : entry.getValue().getRawData()) out.writeLong(word);
                }));
            }
            fields.put("heightmaps", heightmaps);
            fields.put("post_processing", digest(out -> {
                for (var section : chunk.getPostProcessing()) {
                    out.writeInt(section == null ? 0 : section.size());
                    if (section != null) for (short offset : section) out.writeShort(offset);
                }
            }));
        }
        if (stage.isOrAfter(ChunkStatus.FEATURES)) {
            Map<String, String> blockEntities = new TreeMap<>();
            for (var pos : proto.getBlockEntitiesPos()) {
                var tag = Objects.requireNonNull(proto.getBlockEntityNbtForSaving(pos, level.registryAccess()));
                blockEntities.put(Long.toString(pos.asLong()), tag.getString("id").orElseThrow());
            }
            fields.put("block_entities", blockEntities);
            fields.put("entities", digest(out -> {
                for (CompoundTag entity : proto.getEntities()) {
                    out.writeUTF(entity.getString("id").orElseThrow());
                    var pos = entity.getList("Pos").orElseThrow();
                    for (int axis = 0; axis < 3; axis++) out.writeDouble(pos.getDouble(axis).orElseThrow());
                }
            }));
        }
        if (stage.isOrAfter(ChunkStatus.INITIALIZE_LIGHT)) {
            fields.put("light_correct", chunk.isLightCorrect());
            fields.put("block_light", light(chunk.starlight$getBlockNibbles()));
            fields.put("sky_light", light(chunk.starlight$getSkyNibbles()));
        }
        return fields;
    }
}
