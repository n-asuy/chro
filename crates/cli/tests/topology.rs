/// The operator client must build without the embedded server and its runtime.
#[test]
fn operator_client_does_not_depend_on_server_implementation() {
    let manifest = include_str!("../Cargo.toml");
    for dependency in ["chro-server", "db =", "executors"] {
        assert!(
            !manifest.contains(dependency),
            "CLI implementation dependency: {dependency}"
        );
    }
    assert!(
        !include_str!("../src/skill.rs").contains("../../server/"),
        "CLI resources belong to the CLI package"
    );
    let server = include_str!("../../server/Cargo.toml");
    assert!(
        server.contains("cli ="),
        "the server must call the same CLI library"
    );
}
