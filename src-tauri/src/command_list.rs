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
    add_member,
    answer_close,
    app_info,
    continue_message,
    create_room,
    decide_message,
    delete_template,
    delete_worktree,
    get_room,
    get_template,
    inspect_repo,
    list_models,
    list_providers,
    list_rooms,
    list_templates,
    mark_room_read,
    post_message,
    read_messages,
    read_room_events,
    remove_member,
    retry_member,
    room_template,
    save_template,
    set_room_state,
    update_room,
    worktree_status,
}
