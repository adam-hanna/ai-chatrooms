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
    answer_approval,
    answer_close,
    app_info,
    compact_member,
    continue_message,
    create_room,
    decide_message,
    delete_template,
    delete_worktree,
    describe_session,
    edit_member,
    get_agent_defaults,
    get_member_settings,
    get_room,
    get_template,
    inspect_repo,
    list_approval_rules,
    list_approvals,
    list_models,
    list_providers,
    list_rooms,
    list_sessions,
    list_templates,
    mark_room_read,
    post_message,
    read_messages,
    read_room_events,
    read_transcript,
    remove_member,
    restart_member,
    retry_member,
    revoke_approval_rule,
    room_template,
    save_template,
    set_agent_defaults,
    set_room_state,
    start_fresh,
    stop_turn,
    update_room,
    worktree_status,
}
