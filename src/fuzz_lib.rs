#![cfg(feature = "fuzzing")]
#![allow(dead_code)]

include!("main.rs");

pub fn fuzz_textual_tool_call(bytes: &[u8]) {
    if let Ok(text) = std::str::from_utf8(bytes) {
        static SPECS: std::sync::LazyLock<Vec<message::ToolSpec>> = std::sync::LazyLock::new(|| tools::Toolbox::standard().specs());
        let _ = provider::calls_in_text(text, &SPECS);
        let _ = agent::action::displayed_tool_call(text);
    }
}

pub fn fuzz_shell_policy(bytes: &[u8]) {
    if let Ok(text) = std::str::from_utf8(bytes) {
        let _ = tools::command_segments(text);
        let _ = tools::command_words(text);
        let _ = tools::is_read_only(text);
        let _ = Policy::new(Mode::Guarded, []).check("shell", tools::Effect::Exec, &serde_json::json!({"command": text}));
    }
}

pub fn fuzz_workspace_import(bytes: &[u8]) {
    transfer::fuzz_package(bytes);
}

pub fn fuzz_session_loader(bytes: &[u8]) {
    let _ = session::Session::read_records(std::io::Cursor::new(bytes), |_, _| {});
}
