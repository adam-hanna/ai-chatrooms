// The one list of the Tauri commands of the app.
//
// `build.rs` includes this file. It makes an `allow-<command>` permission for
// each command and grants it to the main window in the generated
// `capabilities/commands.json`. `commands.rs` includes it to make the invoke
// handler and `COMMAND_NAMES`. Each of them defines its own `command_list!`
// macro. Do not grant a command anywhere else.
//
// #459 (`docs/design-agent-view.md`, section 3.2): the second list,
// `agent_window_commands!`, names the commands that an agent window can
// call. Each name must also be in `command_list!`. `build.rs` grants them to
// each window with a label `agent-*` in the generated
// `capabilities/agent-commands.json`, and fails the build for a name that is
// not in `command_list!`. `commands.rs` makes `AGENT_WINDOW_COMMAND_NAMES`.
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
    choose_cli_path,
    clear_cli_path,
    compact_member,
    continue_message,
    create_room,
    decide_message,
    delete_room,
    delete_template,
    delete_worktree,
    describe_session,
    edit_member,
    export_room,
    get_agent,
    get_agent_defaults,
    get_data_info,
    get_member_settings,
    get_notification_settings,
    get_provider_settings,
    get_repo_trust,
    get_room,
    get_room_defaults,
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
    open_agent_window,
    post_message,
    read_messages,
    read_room_events,
    read_transcript,
    read_turn,
    read_turn_row,
    remove_member,
    restart_member,
    retry_member,
    reveal_data_dir,
    revoke_approval_rule,
    room_template,
    save_template,
    send_test_notification,
    set_agent_defaults,
    set_api_key_fallback,
    set_moderator,
    set_notification_settings,
    set_provider_settings,
    set_repo_trust,
    set_room_defaults,
    set_room_state,
    start_fresh,
    stop_turn,
    update_room,
    worktree_status,
}

// The commands of an agent window. The same rules: one command on each line,
// in alphabetical order, with a comma after each.
agent_window_commands! {
    get_agent,
    read_room_events,
    read_transcript,
    read_turn,
    stop_turn,
}
