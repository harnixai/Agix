//! 每个会话起步时的工具：碰本机文件与进程的工具只随 `coding-tools`（它带上权限单元）进来，
//! 不随 `agix-tools/coding`——那个开关构建图里任何一个 crate 都能打开。合并开关的场景用
//! `cargo test -p agix-assembly --no-default-features --features tools/coding --test session_tools`
//! 跑。

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[test]
fn the_guarded_tools_come_only_with_the_coding_tools_unit() {
    let modules = assembly::modules::compiled();
    let coding = modules.contains(&"coding-tools");
    assert!(!coding || modules.contains(&"permissions"), "{modules:?}");
    let tools = assembly::modules::session_tools();
    for name in tools::GUARDED_TOOLS {
        let expected = coding && !name.ends_with("Worktree");
        assert_eq!(
            tools.get(name).is_some(),
            expected,
            "{name}, with modules {modules:?}"
        );
    }
}
