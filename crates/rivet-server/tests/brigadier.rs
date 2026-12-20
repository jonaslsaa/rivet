//! Isolate the process-wide provider switch from tests that already boot a server.

use rivet_brigadier::CommandDispatcher;
use rivet_brigadier::exceptions::{CommandSyntaxException, exception_type_eq};
use rivet_server::server::{Server, ServerConfig};

#[test]
fn server_boot_installs_minecraft_exceptions_once() {
    let upstream = CommandSyntaxException::built_in_exceptions();
    let before = upstream.dispatcher_unknown_command().create();

    let _server = Server::new(ServerConfig::default());
    let installed = CommandSyntaxException::built_in_exceptions();
    let error = CommandDispatcher::<String>::new()
        .execute_string("", String::new())
        .unwrap_err();
    assert!(exception_type_eq(
        error.get_type(),
        installed.dispatcher_unknown_command()
    ));
    assert!(!exception_type_eq(error.get_type(), before.get_type()));
    assert_ne!(
        error.get_raw_message().get_string(),
        before.get_raw_message().get_string()
    );

    let _second = Server::new(ServerConfig::default());
    assert!(exception_type_eq(
        error.get_type(),
        CommandSyntaxException::built_in_exceptions().dispatcher_unknown_command()
    ));
}
