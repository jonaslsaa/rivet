//! Port of `net.minecraft.commands.BrigadierExceptions` (Paper 26.2).
//!
//! Brigadier consumes `Message.getString()`. Resolve the server's English
//! diagnostics at that boundary, with the same argument order as Minecraft's
//! `Component.translatableEscape`. The keys whose text already agrees with
//! upstream use a separate set of types, preserving provider-local identity.

use std::sync::{Arc, LazyLock};

use rivet_brigadier::LiteralMessage;
use rivet_brigadier::exceptions::{
    BuiltInExceptionProvider, BuiltInExceptions, Dynamic2CommandExceptionType,
    DynamicCommandExceptionType, SimpleCommandExceptionType,
};

pub(super) struct BrigadierExceptions;

static COMMON: LazyLock<BuiltInExceptions> = LazyLock::new(BuiltInExceptions::new);

// argument.{double,float,integer,long}.{low,big}
fn too_small(kind: &'static str) -> Dynamic2CommandExceptionType {
    Dynamic2CommandExceptionType::new(move |found, min| {
        Arc::new(LiteralMessage::new(format!(
            "{kind} must not be less than {min}: found {found}"
        )))
    })
}

fn too_big(kind: &'static str) -> Dynamic2CommandExceptionType {
    Dynamic2CommandExceptionType::new(move |found, max| {
        Arc::new(LiteralMessage::new(format!(
            "{kind} must not be more than {max}: found {found}"
        )))
    })
}

static DOUBLE_TOO_SMALL: LazyLock<Dynamic2CommandExceptionType> =
    LazyLock::new(|| too_small("Double"));
static DOUBLE_TOO_BIG: LazyLock<Dynamic2CommandExceptionType> = LazyLock::new(|| too_big("Double"));
static FLOAT_TOO_SMALL: LazyLock<Dynamic2CommandExceptionType> =
    LazyLock::new(|| too_small("Float"));
static FLOAT_TOO_BIG: LazyLock<Dynamic2CommandExceptionType> = LazyLock::new(|| too_big("Float"));
static INTEGER_TOO_SMALL: LazyLock<Dynamic2CommandExceptionType> =
    LazyLock::new(|| too_small("Integer"));
static INTEGER_TOO_BIG: LazyLock<Dynamic2CommandExceptionType> =
    LazyLock::new(|| too_big("Integer"));
static LONG_TOO_SMALL: LazyLock<Dynamic2CommandExceptionType> = LazyLock::new(|| too_small("Long"));
static LONG_TOO_BIG: LazyLock<Dynamic2CommandExceptionType> = LazyLock::new(|| too_big("Long"));

// parsing.quote.escape
static READER_INVALID_ESCAPE: LazyLock<DynamicCommandExceptionType> = LazyLock::new(|| {
    DynamicCommandExceptionType::new(|character| {
        Arc::new(LiteralMessage::new(format!(
            "Invalid escape sequence '\\{character}' in quoted string"
        )))
    })
});

// parsing.bool.invalid
static READER_INVALID_BOOL: LazyLock<DynamicCommandExceptionType> = LazyLock::new(|| {
    DynamicCommandExceptionType::new(|value| {
        Arc::new(LiteralMessage::new(format!(
            "Invalid boolean: expected 'true' or 'false' but found '{value}'"
        )))
    })
});

// parsing.bool.expected
static READER_EXPECTED_BOOL: LazyLock<SimpleCommandExceptionType> =
    LazyLock::new(|| SimpleCommandExceptionType::new(LiteralMessage::new("Expected boolean")));

// command.unknown.command
static DISPATCHER_UNKNOWN_COMMAND: LazyLock<SimpleCommandExceptionType> = LazyLock::new(|| {
    SimpleCommandExceptionType::new(LiteralMessage::new(
        "Unknown or incomplete command. See below for error",
    ))
});

impl BuiltInExceptionProvider for BrigadierExceptions {
    fn double_too_low(&self) -> &Dynamic2CommandExceptionType {
        &DOUBLE_TOO_SMALL
    }

    fn double_too_high(&self) -> &Dynamic2CommandExceptionType {
        &DOUBLE_TOO_BIG
    }

    fn float_too_low(&self) -> &Dynamic2CommandExceptionType {
        &FLOAT_TOO_SMALL
    }

    fn float_too_high(&self) -> &Dynamic2CommandExceptionType {
        &FLOAT_TOO_BIG
    }

    fn integer_too_low(&self) -> &Dynamic2CommandExceptionType {
        &INTEGER_TOO_SMALL
    }

    fn integer_too_high(&self) -> &Dynamic2CommandExceptionType {
        &INTEGER_TOO_BIG
    }

    fn long_too_low(&self) -> &Dynamic2CommandExceptionType {
        &LONG_TOO_SMALL
    }

    fn long_too_high(&self) -> &Dynamic2CommandExceptionType {
        &LONG_TOO_BIG
    }

    fn literal_incorrect(&self) -> &DynamicCommandExceptionType {
        COMMON.literal_incorrect()
    }

    fn reader_expected_start_of_quote(&self) -> &SimpleCommandExceptionType {
        COMMON.reader_expected_start_of_quote()
    }

    fn reader_expected_end_of_quote(&self) -> &SimpleCommandExceptionType {
        COMMON.reader_expected_end_of_quote()
    }

    fn reader_invalid_escape(&self) -> &DynamicCommandExceptionType {
        &READER_INVALID_ESCAPE
    }

    fn reader_invalid_bool(&self) -> &DynamicCommandExceptionType {
        &READER_INVALID_BOOL
    }

    fn reader_invalid_int(&self) -> &DynamicCommandExceptionType {
        COMMON.reader_invalid_int()
    }

    fn reader_expected_int(&self) -> &SimpleCommandExceptionType {
        COMMON.reader_expected_int()
    }

    fn reader_invalid_long(&self) -> &DynamicCommandExceptionType {
        COMMON.reader_invalid_long()
    }

    fn reader_expected_long(&self) -> &SimpleCommandExceptionType {
        COMMON.reader_expected_long()
    }

    fn reader_invalid_double(&self) -> &DynamicCommandExceptionType {
        COMMON.reader_invalid_double()
    }

    fn reader_expected_double(&self) -> &SimpleCommandExceptionType {
        COMMON.reader_expected_double()
    }

    fn reader_invalid_float(&self) -> &DynamicCommandExceptionType {
        COMMON.reader_invalid_float()
    }

    fn reader_expected_float(&self) -> &SimpleCommandExceptionType {
        COMMON.reader_expected_float()
    }

    fn reader_expected_bool(&self) -> &SimpleCommandExceptionType {
        &READER_EXPECTED_BOOL
    }

    fn reader_expected_symbol(&self) -> &DynamicCommandExceptionType {
        COMMON.reader_expected_symbol()
    }

    fn dispatcher_unknown_command(&self) -> &SimpleCommandExceptionType {
        &DISPATCHER_UNKNOWN_COMMAND
    }

    fn dispatcher_unknown_argument(&self) -> &SimpleCommandExceptionType {
        COMMON.dispatcher_unknown_argument()
    }

    fn dispatcher_expected_argument_separator(&self) -> &SimpleCommandExceptionType {
        COMMON.dispatcher_expected_argument_separator()
    }

    fn dispatcher_parse_exception(&self) -> &DynamicCommandExceptionType {
        COMMON.dispatcher_parse_exception()
    }
}
