// The one list of the Tauri commands of the app.
//
// `build.rs` includes this file to make an `allow-<command>` permission for each
// command. `commands.rs` includes it to make the invoke handler and
// `COMMAND_NAMES`. Each of them defines its own `command_list!` macro.
//
// Keep one command on each line, in alphabetical order, with a comma after each.
// Then git can merge two branches that each add a command, except when both
// lines land in the same place. After you add a command here, grant its
// permission in `capabilities/main.json`. A test checks that the two lists
// agree.
command_list! {
    app_info,
}
