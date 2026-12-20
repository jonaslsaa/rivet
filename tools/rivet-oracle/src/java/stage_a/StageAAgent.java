package rivet.stagea;

import java.lang.classfile.ClassFile;
import java.lang.classfile.ClassTransform;
import java.lang.classfile.Opcode;
import java.lang.classfile.instruction.ReturnInstruction;
import java.lang.constant.ClassDesc;
import java.lang.constant.MethodTypeDesc;
import java.lang.instrument.ClassFileTransformer;
import java.lang.instrument.Instrumentation;
import java.security.ProtectionDomain;
import java.util.function.Consumer;

/**
 * Moonrise uses FULL-level tickets for LIGHT and SPAWN. By the time the tick
 * thread observes a status callback the proto may already have been promoted.
 * Observe the actual publication on its owning worker. Keep the original
 * method, its return, and all scheduler logic intact.
 */
public final class StageAAgent implements ClassFileTransformer {
    public static volatile Consumer<Object> listener;

    public static void premain(String options, Instrumentation instrumentation) {
        instrumentation.addTransformer(new StageAAgent());
    }

    public static void published(Object proto) {
        var current = listener;
        if (current != null) current.accept(proto);
    }

    @Override
    public byte[] transform(ClassLoader loader, String name, Class<?> type, ProtectionDomain domain, byte[] bytes) {
        if (!"net/minecraft/world/level/chunk/ProtoChunk".equals(name)) return null;
        ClassFile file = ClassFile.of();
        return file.transformClass(file.parse(bytes), ClassTransform.transformingMethodBodies(
                method -> method.methodName().equalsString("setPersistedStatus"),
                (code, element) -> {
                    if (element instanceof ReturnInstruction ret && ret.opcode() == Opcode.RETURN) {
                        code.aload(0).invokestatic(ClassDesc.of("rivet.stagea.StageAAgent"), "published",
                                MethodTypeDesc.ofDescriptor("(Ljava/lang/Object;)V"));
                    }
                    code.with(element);
                }));
    }
}
