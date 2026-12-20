package rivet.oracle;

import com.destroystokyo.paper.event.profile.ProfileWhitelistVerifyEvent;
import io.papermc.paper.connection.PlayerConfigurationConnection;
import io.papermc.paper.connection.PlayerLoginConnection;
import io.papermc.paper.event.connection.PlayerConnectionValidateLoginEvent;
import io.papermc.paper.event.player.PlayerServerFullCheckEvent;
import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.StandardOpenOption;
import net.kyori.adventure.text.Component;
import org.bukkit.Bukkit;
import org.bukkit.event.Event;
import org.bukkit.event.EventHandler;
import org.bukkit.event.EventPriority;
import org.bukkit.event.Listener;
import org.bukkit.event.player.PlayerLoginEvent;
import org.bukkit.plugin.java.JavaPlugin;

/** Read-only observer of the Paper login and configuration HandlerLists. */
@SuppressWarnings("removal")
public final class LoginEventsProbe extends JavaPlugin implements Listener {
    private final Path capture = Path.of("login-events.tsv");

    @Override
    public void onEnable() {
        try {
            Files.writeString(capture, "event\tprimary\tstate\n");
        } catch (IOException error) {
            throw new IllegalStateException(error);
        }
        Bukkit.getPluginManager().registerEvents(this, this);
    }

    private void record(Event event, String state) throws IOException {
        Files.writeString(capture, event.getEventName() + "\t" + Bukkit.isPrimaryThread()
            + "\t" + state + "\n", StandardOpenOption.APPEND);
    }

    @EventHandler(priority = EventPriority.MONITOR)
    public void whitelist(ProfileWhitelistVerifyEvent event) throws IOException {
        record(event, event.getPlayerProfile().getName() + " " + event.isWhitelistEnabled() + " "
            + event.isOp() + " " + event.isWhitelisted() + " " + (event.kickMessage() != null));
    }

    @EventHandler(priority = EventPriority.MONITOR)
    public void capacity(PlayerServerFullCheckEvent event) throws IOException {
        record(event, event.getPlayerProfile().getName() + " " + event.isAllowed());
    }

    @EventHandler(priority = EventPriority.MONITOR)
    public void validate(PlayerConnectionValidateLoginEvent event) throws IOException {
        String phase = event.getConnection() instanceof PlayerLoginConnection ? "login"
            : event.getConnection() instanceof PlayerConfigurationConnection ? "configuration" : "unknown";
        record(event, phase + " " + event.isAllowed() + " " + (event.getKickMessage() != null));
    }

    @EventHandler(priority = EventPriority.MONITOR)
    public void login(PlayerLoginEvent event) throws IOException {
        record(event, event.getPlayer().getName() + " " + event.getResult() + " "
            + event.kickMessage().equals(Component.empty()) + " "
            + event.getHostname().equals("127.0.0.1:" + Bukkit.getPort()) + " "
            + event.getAddress().equals(event.getRealAddress()));
    }
}
