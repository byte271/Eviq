use std::ffi::OsStr;
use std::process::Command;
use std::sync::OnceLock;

static POLICY: OnceLock<(Option<String>, Vec<String>)> = OnceLock::new();

fn sensitive(name: &OsStr, provider_key: Option<&str>) -> bool {
    let name = name.to_string_lossy().to_ascii_uppercase();
    provider_key.is_some_and(|key| name.eq_ignore_ascii_case(key))
        || ["_API_KEY", "_TOKEN", "_SECRET", "_SECRET_KEY", "_PASSWORD", "_CREDENTIALS", "_PRIVATE_KEY", "_PAT", "_AUTH", "_DSN"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
        || matches!(
            name.as_str(),
            "API_KEY" | "TOKEN" | "SECRET" | "PASSWORD" | "SSH_AUTH_SOCK" | "AWS_ACCESS_KEY_ID" | "AWS_SECRET_ACCESS_KEY" | "DATABASE_URL"
        )
}

fn allowed(name: &OsStr, provider_key: Option<&str>, extra: &[String]) -> bool {
    if sensitive(name, provider_key) {
        return false;
    }
    let Some(name) = name.to_str() else { return false };
    let name = if cfg!(windows) { std::borrow::Cow::Owned(name.to_ascii_uppercase()) } else { std::borrow::Cow::Borrowed(name) };
    matches!(
        name.as_ref(),
        "PATH"
            | "HOME"
            | "USER"
            | "LOGNAME"
            | "SHELL"
            | "TERM"
            | "COLORTERM"
            | "LANG"
            | "LANGUAGE"
            | "TZ"
            | "TMPDIR"
            | "TMP"
            | "TEMP"
            | "SYSTEMROOT"
            | "WINDIR"
            | "COMSPEC"
            | "PATHEXT"
            | "USERPROFILE"
            | "APPDATA"
            | "LOCALAPPDATA"
            | "PROGRAMDATA"
            | "PROGRAMFILES"
            | "PROGRAMFILES(X86)"
            | "DISPLAY"
            | "WAYLAND_DISPLAY"
            | "XAUTHORITY"
            | "XDG_RUNTIME_DIR"
            | "XDG_CONFIG_HOME"
            | "XDG_CACHE_HOME"
            | "XDG_DATA_HOME"
            | "CARGO_HOME"
            | "CARGO_TARGET_DIR"
            | "RUSTUP_HOME"
            | "RUSTUP_TOOLCHAIN"
            | "GOPATH"
            | "GOROOT"
            | "GOCACHE"
            | "GOMODCACHE"
            | "JAVA_HOME"
            | "NVM_DIR"
            | "PYTHONHOME"
            | "PYTHONPATH"
            | "VIRTUAL_ENV"
            | "PAGER"
            | "GIT_PAGER"
            | "GIT_TERMINAL_PROMPT"
            | "EVIQ"
            | "EVIQ_CONFIG_DIR"
    ) || name.starts_with("LC_")
        || extra.iter().any(|key| if cfg!(windows) { name.eq_ignore_ascii_case(key) } else { name == key.as_str() })
}

pub fn command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    let (provider_key, extra) = POLICY.get_or_init(|| {
        let cfg = crate::config::Config::load().unwrap_or_default();
        (cfg.api_key_env, cfg.tool_env_allow)
    });
    cmd.env_clear().envs(std::env::vars_os().filter(|(name, _)| allowed(name, provider_key.as_deref(), extra)));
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
        for name in [
            "OPENAI_API_KEY",
            "GITHUB_TOKEN",
            "DB_PASSWORD",
            "SSH_AUTH_SOCK",
            "CUSTOM_VALUE",
            "AWS_SECRET_ACCESS_KEY",
            "SIGNING_PRIVATE_KEY",
        ] {
            assert!(sensitive(OsStr::new(name), Some("CUSTOM_VALUE")), "{name}");
        }
        for name in ["PATH", "HOME", "RUSTUP_HOME", "LC_ALL", "CARGO_TARGET_DIR", "CUSTOM_FLAG"] {
            assert!(!sensitive(OsStr::new(name), Some("CUSTOM_VALUE")), "{name}");
        }
    }

    #[test]
    fn only_named_environment_variables_pass_and_credentials_stay_blocked() {
        let extra = vec!["BUILD_PROFILE".to_owned(), "AWS_SECRET_ACCESS_KEY".to_owned(), "MODEL_AUTH".to_owned()];
        for name in ["PATH", "LC_ALL", "CARGO_HOME", "BUILD_PROFILE"] {
            assert!(allowed(OsStr::new(name), Some("MODEL_AUTH"), &extra), "{name}");
        }
        for name in ["BUILD_PROFILE_OTHER", "DATABASE_URL", "AWS_SECRET_ACCESS_KEY", "MODEL_AUTH"] {
            assert!(!allowed(OsStr::new(name), Some("MODEL_AUTH"), &extra), "{name}");
        }
    }
}
