package rivet.damage;

import com.google.gson.JsonObject;
import com.mojang.authlib.GameProfile;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.UUID;
import net.minecraft.core.registries.Registries;
import net.minecraft.server.level.ClientInformation;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.server.level.ServerPlayer;
import net.minecraft.world.Difficulty;
import net.minecraft.world.damagesource.DamageSource;
import net.minecraft.world.entity.EntityTypes;
import net.minecraft.world.entity.EquipmentSlot;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.ai.attributes.Attributes;
import net.minecraft.world.entity.monster.zombie.Zombie;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.entity.projectile.arrow.Arrow;
import net.minecraft.world.entity.projectile.throwableitemprojectile.Snowball;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.item.Items;
import net.minecraft.world.item.enchantment.EnchantmentHelper;
import net.minecraft.world.item.enchantment.Enchantments;
import net.minecraft.world.level.GameType;
import org.bukkit.Bukkit;
import org.bukkit.craftbukkit.CraftWorld;
import org.bukkit.craftbukkit.entity.CraftHumanEntity;
import org.bukkit.event.EventHandler;
import org.bukkit.event.Listener;
import org.bukkit.event.entity.EntityDamageEvent;
import org.bukkit.plugin.java.JavaPlugin;

/** Observes the real damage event and post-hit state on a freshly booted Paper server. */
public final class DamagePipelineProbe extends JavaPlugin implements Listener {
    private final StringBuilder rows = new StringBuilder();
    private EntityDamageEvent event;

    // Like GameTestHelper.makeMockPlayer, with a CraftHumanEntity for Bukkit events
    // and an explicit armor input (the ordinary attribute never goes negative).
    private static final class ProbePlayer extends Player {
        private CraftHumanEntity human;
        private final int armor;
        private Float beforeBlocking;

        ProbePlayer(ServerLevel level, int armor, int id) {
            super(level, new GameProfile(new UUID(0, id), "probe" + id));
            this.armor = armor;
        }

        @Override public GameType gameMode() { return GameType.SURVIVAL; }
        @Override public int getArmorValue() { return armor; }
        @Override public CraftHumanEntity getBukkitEntity() {
            if (human == null) human = new CraftHumanEntity(level().getCraftServer(), this);
            return human;
        }

        @Override
        public float applyItemBlocking(ServerLevel level, DamageSource source, float damage, boolean dryRun) {
            if (dryRun) beforeBlocking = damage;
            return super.applyItemBlocking(level, source, damage, dryRun);
        }
    }

    @EventHandler
    public void damage(EntityDamageEvent event) {
        this.event = event;
    }

    private static String bits(float value) {
        return "0x%08x".formatted(Float.floatToIntBits(value));
    }

    private void hit(ServerLevel level, LivingEntity victim, String kind, DamageSource source, float raw) {
        JsonObject row = new JsonObject();
        JsonObject input = new JsonObject();
        JsonObject result = new JsonObject();
        row.add("input", input);
        row.add("result", result);
        input.addProperty("victim", victim instanceof ServerPlayer ? "server_player" : victim instanceof Player ? "player" : "zombie");
        input.addProperty("source", kind);
        ItemStack weapon = source.getWeaponItem();
        result.addProperty("hasWeapon", weapon != null);
        if (weapon != null) {
            var breach = level.registryAccess().lookupOrThrow(Registries.ENCHANTMENT).getOrThrow(Enchantments.BREACH);
            input.addProperty("breach", EnchantmentHelper.getItemEnchantmentLevel(breach, weapon));
        }
        input.addProperty("difficulty", level.getDifficulty().getSerializedName());
        input.addProperty("raw", bits(raw));
        input.addProperty("armor", victim.getArmorValue());
        input.addProperty("initialHealth", bits(victim.getHealth()));
        input.addProperty("initialAbsorption", bits(victim.getAbsorptionAmount()));
        input.addProperty("initialTime", victim.invulnerableTime);
        input.addProperty("initialHurtTime", victim.hurtTime);
        input.addProperty("initialLastHurt", bits(victim.lastHurt));
        event = null;
        boolean success = victim.hurtServer(level, source, raw);
        if (victim instanceof ProbePlayer player && player.beforeBlocking != null) {
            result.addProperty("beforeBlocking", bits(player.beforeBlocking));
        }
        if (event != null) {
            if (event.getEntity() != victim.getBukkitEntity() || event.isCancelled()) throw new AssertionError(row);
            result.addProperty("base", bits((float) event.getDamage()));
            result.addProperty("invulnerability", bits((float) event.getDamage(EntityDamageEvent.DamageModifier.INVULNERABILITY_REDUCTION)));
            result.addProperty("armorDelta", bits((float) event.getDamage(EntityDamageEvent.DamageModifier.ARMOR)));
            result.addProperty("absorptionDelta", bits((float) event.getDamage(EntityDamageEvent.DamageModifier.ABSORPTION)));
            result.addProperty("finalDamage", bits((float) event.getFinalDamage()));
        }
        result.addProperty("success", success);
        result.addProperty("health", bits(victim.getHealth()));
        result.addProperty("absorption", bits(victim.getAbsorptionAmount()));
        result.addProperty("invulnerableTime", victim.invulnerableTime);
        result.addProperty("hurtTime", victim.hurtTime);
        result.addProperty("lastHurt", bits(victim.lastHurt));
        result.addProperty("entries", victim.getCombatTracker().entries.size());
        rows.append(row).append('\n');
    }

    private void record(ServerLevel level) {
        ProbePlayer attacker = new ProbePlayer(level, 0, 1);
        DamageSource thrown = level.damageSources().thrown(new Snowball(EntityTypes.SNOWBALL, level), attacker);
        DamageSource explosion = level.damageSources().explosion(null);
        DamageSource mob = level.damageSources().mobAttack(new Zombie(level));
        for (Difficulty difficulty : Difficulty.values()) {
            level.getServer().setDifficulty(level, difficulty, null, true);
            if (level.getDifficulty() != difficulty) throw new AssertionError(difficulty);
            for (float raw : new float[] {0F, -0F, -1F, Float.NEGATIVE_INFINITY, Float.NaN,
                    Float.POSITIVE_INFINITY, Float.MAX_VALUE, Float.MAX_VALUE / 2, Float.MIN_VALUE, 6F}) {
                hit(level, new ProbePlayer(level, 0, 2), "explosion", explosion, raw);
                hit(level, new ProbePlayer(level, 0, 2), "thrown", thrown, raw);
                hit(level, new ProbePlayer(level, 0, 2), "mob", mob, raw);
            }
            // A ServerPlayer has an additional post-event zero check. The player
            // is local to the probe, so omit the connection-loaded invulnerability check.
            ServerPlayer serverPlayer = new ServerPlayer(level.getServer(), level,
                    new GameProfile(new UUID(0, 3), "probe3"), ClientInformation.createDefault()) {
                @Override public boolean isInvulnerableTo(ServerLevel world, DamageSource source) { return false; }
            };
            hit(level, serverPlayer, "thrown", thrown, 0F);
            hit(level, serverPlayer, "thrown", thrown, -0F);
            hit(level, serverPlayer, "explosion", explosion, -1F);
            serverPlayer.getAttribute(Attributes.MAX_ABSORPTION).setBaseValue(10);
            serverPlayer.setAbsorptionAmount(10F);
            hit(level, serverPlayer, "explosion", explosion, 4F);
            hit(level, serverPlayer, "thrown", thrown, 0F);
            hit(level, new Zombie(level), "thrown", thrown, 0F);
            for (float lastHurt : new float[] {0F, 2F}) {
                for (float raw : new float[] {0F, 1F, 4F, Float.POSITIVE_INFINITY}) {
                    ProbePlayer player = new ProbePlayer(level, 0, 2);
                    player.invulnerableTime = player.invulnerableDuration;
                    player.lastHurt = lastHurt;
                    hit(level, player, "explosion", explosion, raw);
                }
            }
        }
        level.getServer().setDifficulty(level, Difficulty.NORMAL, null, true);
        DamageSource melee = level.damageSources().playerAttack(attacker);
        DamageSource arrow = level.damageSources().arrow(
            new Arrow(level, attacker, new ItemStack(Items.ARROW), new ItemStack(Items.BOW)), attacker);
        DamageSource unarmedArrow = level.damageSources().arrow(
            new Arrow(level, attacker, new ItemStack(Items.ARROW), null), attacker);
        for (int armor : new int[] {-3, 18}) {
            hit(level, new ProbePlayer(level, armor, 2), "generic", level.damageSources().generic(), 6F);
            hit(level, new ProbePlayer(level, armor, 2), "thrown", thrown, 6F);
            hit(level, new ProbePlayer(level, armor, 2), "melee", melee, 6F);
            hit(level, new ProbePlayer(level, armor, 2), "arrow", arrow, 6F);
            hit(level, new ProbePlayer(level, armor, 2), "unarmed_arrow", unarmedArrow, 6F);
        }
        ItemStack mace = new ItemStack(Items.MACE);
        for (int enchantmentLevel = 1; enchantmentLevel <= 4; enchantmentLevel++) {
            mace.enchant(level.registryAccess().lookupOrThrow(Registries.ENCHANTMENT).getOrThrow(Enchantments.BREACH), enchantmentLevel);
            attacker.setItemSlot(EquipmentSlot.MAINHAND, mace);
            for (int armor : new int[] {-3, 4, 18, 32}) {
                hit(level, new ProbePlayer(level, armor, 2), "melee", melee, 6F);
            }
        }
    }

    @Override
    public void onEnable() {
        Bukkit.getPluginManager().registerEvents(this, this);
        Bukkit.getScheduler().runTask(this, () -> {
            try {
                record(((CraftWorld) Bukkit.getWorlds().getFirst()).getHandle());
                Files.writeString(Path.of("hurt.jsonl"), rows);
            } catch (Exception error) {
                throw new IllegalStateException(error);
            } finally {
                Bukkit.shutdown();
            }
        });
    }
}
