fn main() -> anyhow::Result<()> {
    anyhow::ensure!(
        std::env::var("HYPRSHELL_ISOLATED_TEST").as_deref() == Ok("1"),
        "Run only through the isolated binding-cleanup harness"
    );
    hyprshell_exec_lib::binds::remove_hyprshell_keybinds()
}
