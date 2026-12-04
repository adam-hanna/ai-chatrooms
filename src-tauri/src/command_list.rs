// The one list of the Tauri commands of the app.
//
// `build.rs` includes this file. It makes an `allow-<command>` permission for
// each command and grants it to the main window in the generated
// `capabilities/commands.json`. `commands.rs` includes it to make the invoke
// handler and `COMMAND_NAMES`. Each of them defines its own `command_list!`
// macro. Do not grant a command anywhere else.
//
// Keep one command on each line, in alphabetical order, with a comma after each.
// Then git can merge two branches that each add a command, except when both
// lines land in the same place. A frontend test checks the format and that
// `COMMANDS` in `src/core/commands.ts` has the same names.
command_list! {
    app_info,
    create_room,
    get_room,
    list_providers,
    list_rooms,
    post_message,
    read_messages,
    retry_member,
}
