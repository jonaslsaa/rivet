//! `net.minecraft.commands`.

use std::sync::atomic::Ordering;

use rivet_brigadier::exceptions::command_syntax_exception::{
    BUILT_IN_EXCEPTIONS, ENABLE_COMMAND_STACK_TRACES,
};

mod brigadier_exceptions;

/// The Brigadier part of Minecraft's `SharedConstants` static initializer.
/// Both server startup and standalone Minecraft command dispatch need it
/// before parsing any arguments. COMMAND_STACK_TRACES defaults to false.
pub fn init_brigadier() {
    BUILT_IN_EXCEPTIONS.get_or_init(|| {
        ENABLE_COMMAND_STACK_TRACES.store(false, Ordering::Relaxed);
        &brigadier_exceptions::BrigadierExceptions
    });
}
