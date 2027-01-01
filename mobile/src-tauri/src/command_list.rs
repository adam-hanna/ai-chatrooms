// The one list of the Tauri commands of the phone app. `build.rs` makes the
// permission of each command, `app.rs` registers the handler of each one
// (the file is an expression there, so it has braces and no semicolon),
// and a test checks that `capabilities/default.json` grants exactly these.
// Keep one name on each line, in alphabetical order.
command_list! {
    phone_interest,
    phone_lock,
    phone_log,
    phone_network_changed,
    phone_open,
    phone_pair_begin,
    phone_pair_cancel,
    phone_pair_finish,
    phone_remove_computer,
    phone_remove_phone,
    phone_rename_computer,
    phone_retry,
    phone_scan,
    phone_set_lock,
    phone_settings_set,
    phone_start_again,
    phone_state,
    phone_third_party_notices,
    phone_turn_off,
    phone_unlock,
    remote_call,
}
