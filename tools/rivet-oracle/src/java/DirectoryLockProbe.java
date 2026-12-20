import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.util.DirectoryLock;

/** Cross-process oracle for the actual pinned Paper DirectoryLock. */
public final class DirectoryLockProbe {
    public static void main(String[] args) throws Exception {
        Path world = Path.of(args[1]);
        if (args[0].equals("trace")) {
            trace(world);
        } else if (args[0].equals("contend")) {
            System.out.println("held.locked=" + DirectoryLock.isLocked(world));
            boolean blocked;
            try (DirectoryLock other = DirectoryLock.create(world)) {
                blocked = false;
            } catch (DirectoryLock.LockException e) {
                blocked = true;
            }
            System.out.println("held.createBlocked=" + blocked);
        } else if (args[0].equals("locked")) {
            if (!DirectoryLock.isLocked(world)) throw new AssertionError("expected held lock");
        } else {
            try (DirectoryLock lock = DirectoryLock.create(world)) {
                if (!lock.isValid()) throw new AssertionError("invalid acquired lock");
                System.out.println("READY");
                System.out.flush();
                if (args[0].equals("hold")) System.in.read();
            }
        }
    }

    private static void trace(Path world) throws Exception {
        Path marker = world.resolve(DirectoryLock.LOCK_FILE);
        System.out.println("missing.locked=" + DirectoryLock.isLocked(world));
        System.out.println("missing.created=" + Files.exists(world));
        try (DirectoryLock lock = DirectoryLock.create(world)) {
            if (!lock.isValid()) throw new AssertionError("invalid acquired lock");
            // A second FileChannel in the same JVM throws OverlappingFileLockException.
            // Observe the actual OS contention from an independent Paper process.
            Process observer = new ProcessBuilder(
                Path.of(System.getProperty("java.home"), "bin", "java").toString(),
                "-cp", System.getProperty("java.class.path"), DirectoryLockProbe.class.getName(),
                "contend", world.toString()).inheritIO().start();
            if (observer.waitFor() != 0) throw new AssertionError("lock observer failed");
        }
        System.out.println("released.locked=" + DirectoryLock.isLocked(world));
        System.out.println("released.marker=" + Files.readString(marker));
        Files.writeString(marker, "abcdef");
        try (DirectoryLock lock = DirectoryLock.create(world)) {
            if (!lock.isValid()) throw new AssertionError("invalid reacquired lock");
        }
        System.out.println("reopened.marker=" + Files.readString(marker));
    }
}
