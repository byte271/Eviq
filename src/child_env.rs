use std::ffi::OsStr;
use std::process::Command;
use std::sync::OnceLock;

static PROVIDER_KEY: OnceLock<Option<String>> = OnceLock::new();

fn sensitive(name: &OsStr, provider_key: Option<&str>) -> bool {
    let name = name.to_string_lossy().to_ascii_uppercase();
    provider_key.is_some_and(|key| name.eq_ignore_ascii_case(key))
        || ["_API_KEY", "_TOKEN", "_SECRET", "_SECRET_KEY", "_PASSWORD", "_CREDENTIALS"].iter().any(|suffix| name.ends_with(suffix))
        || matches!(
            name.as_str(),
            "API_KEY" | "TOKEN" | "SECRET" | "PASSWORD" | "SSH_AUTH_SOCK" | "AWS_ACCESS_KEY_ID" | "GH_ENTERPRISE_TOKEN"
        )
}

pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    let provider_key = PROVIDER_KEY.get_or_init(|| crate::config::Config::load().ok().and_then(|cfg| cfg.api_key_env)).as_deref();
    for (name, _) in std::env::vars_os() {
        if sensitive(&name, provider_key) {
            cmd.env_remove(name);
        }
    }
    cmd
}

pub fn async_command(program: impl AsRef<OsStr>) -> tokio::process::Command {
    command(program).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_provider_and_common_credential_names_only() {
        for name in ["OPENAI_API_KEY", "GITHUB_TOKEN", "DB_PASSWORD", "SSH_AUTH_SOCK", "CUSTOM_VALUE"] {
            assert!(sensitive(OsStr::new(name), Some("CUSTOM_VALUE")), "{name}");
        }
        for name in ["PATH", "HOME", "RUSTUP_HOME", "LC_ALL", "CARGO_TARGET_DIR", "CUSTOM_FLAG"] {
            assert!(!sensitive(OsStr::new(name), Some("CUSTOM_VALUE")), "{name}");
        }
    }
}
